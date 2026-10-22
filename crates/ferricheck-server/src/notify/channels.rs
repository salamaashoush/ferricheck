//! What each kind of alert channel needs, and how a message reaches it.

use std::fmt::Write as _;

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use ferricheck_core::ChannelKind;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use uuid::Uuid;

use crate::mail::{Mail, Mailer};

/// The secret half of a channel, stored encrypted.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelConfig {
  Email {
    to: Vec<String>,
  },
  Slack {
    #[serde(rename = "webhookUrl")]
    webhook_url: String,
  },
  Discord {
    #[serde(rename = "webhookUrl")]
    webhook_url: String,
  },
  Teams {
    #[serde(rename = "webhookUrl")]
    webhook_url: String,
  },
  /// Signed with `X-Ferricheck-Signature: t=<unix>,v1=<hex hmac-sha256 of "t.body">`.
  Webhook {
    url: String,
    #[serde(default)]
    secret: Option<String>,
  },
  Pagerduty {
    #[serde(rename = "routingKey")]
    routing_key: String,
  },
}

impl ChannelConfig {
  #[must_use]
  pub const fn kind(&self) -> ChannelKind {
    match self {
      Self::Email { .. } => ChannelKind::Email,
      Self::Slack { .. } => ChannelKind::Slack,
      Self::Discord { .. } => ChannelKind::Discord,
      Self::Teams { .. } => ChannelKind::Teams,
      Self::Webhook { .. } => ChannelKind::Webhook,
      Self::Pagerduty { .. } => ChannelKind::Pagerduty,
    }
  }

  pub fn validate(&self) -> Result<(), String> {
    let https = |url: &str| -> Result<(), String> {
      let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
      if parsed.scheme() == "https" || parsed.host_str() == Some("localhost") || parsed.host_str() == Some("127.0.0.1")
      {
        Ok(())
      } else {
        Err("webhook URLs must use https".to_owned())
      }
    };
    match self {
      Self::Email { to } => {
        if to.is_empty() || to.len() > 20 {
          return Err("between 1 and 20 recipients".to_owned());
        }
        for address in to {
          address
            .parse::<lettre::Address>()
            .map_err(|_| format!("`{address}` is not an email address"))?;
        }
        Ok(())
      },
      Self::Slack { webhook_url } | Self::Discord { webhook_url } | Self::Teams { webhook_url } => https(webhook_url),
      Self::Webhook { url, .. } => https(url),
      Self::Pagerduty { routing_key } => {
        if routing_key.len() == 32 && routing_key.chars().all(|c| c.is_ascii_alphanumeric()) {
          Ok(())
        } else {
          Err("a PagerDuty routing key is 32 letters and digits".to_owned())
        }
      },
    }
  }

  /// The input `validate` judges, as the API names it under `config`.
  #[must_use]
  pub const fn field(&self) -> &'static str {
    match self {
      Self::Email { .. } => "to",
      Self::Slack { .. } | Self::Discord { .. } | Self::Teams { .. } => "webhookUrl",
      Self::Webhook { .. } => "url",
      Self::Pagerduty { .. } => "routingKey",
    }
  }

  /// What the UI shows instead of the secret.
  #[must_use]
  pub fn summary(&self) -> String {
    let host = |url: &str| {
      url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
    };
    match self {
      Self::Email { to } => to.join(", "),
      Self::Slack { webhook_url } | Self::Discord { webhook_url } | Self::Teams { webhook_url } => {
        format!("{} webhook", host(webhook_url))
      },
      Self::Webhook { url, secret } => {
        format!("{}{}", host(url), if secret.is_some() { ", signed" } else { "" })
      },
      Self::Pagerduty { routing_key } => {
        format!("routing key …{}", &routing_key[routing_key.len().saturating_sub(4)..])
      },
    }
  }
}

/// The part of a stored configuration the browser may see. Webhook URLs
/// carry their credential in the path or query, so like keys and signing
/// secrets they are write-only once stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelSettings {
  Email { to: Vec<String> },
  Slack {},
  Discord {},
  Teams {},
  Webhook { signed: bool },
  Pagerduty {},
}

impl From<&ChannelConfig> for ChannelSettings {
  fn from(config: &ChannelConfig) -> Self {
    match config {
      ChannelConfig::Email { to } => Self::Email { to: to.clone() },
      ChannelConfig::Slack { .. } => Self::Slack {},
      ChannelConfig::Discord { .. } => Self::Discord {},
      ChannelConfig::Teams { .. } => Self::Teams {},
      ChannelConfig::Webhook { secret, .. } => Self::Webhook {
        signed: secret.is_some(),
      },
      ChannelConfig::Pagerduty { .. } => Self::Pagerduty {},
    }
  }
}

/// A webhook secret in a patch: absent keeps it, `null` removes it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum SecretPatch {
  #[default]
  Keep,
  Clear,
  Set(String),
}

impl<'de> Deserialize<'de> for SecretPatch {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
  }
}

/// A new configuration for a stored channel. A credential left out keeps
/// the stored one, so editing a channel never needs the browser to know it.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelPatch {
  Email {
    to: Vec<String>,
  },
  Slack {
    #[serde(rename = "webhookUrl", default)]
    webhook_url: Option<String>,
  },
  Discord {
    #[serde(rename = "webhookUrl", default)]
    webhook_url: Option<String>,
  },
  Teams {
    #[serde(rename = "webhookUrl", default)]
    webhook_url: Option<String>,
  },
  Webhook {
    #[serde(default)]
    url: Option<String>,
    /// Omit to keep the stored secret; `null` stops signing.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    secret: SecretPatch,
  },
  Pagerduty {
    #[serde(rename = "routingKey", default)]
    routing_key: Option<String>,
  },
}

impl ChannelPatch {
  /// The configuration after the patch, or the field it leaves without a
  /// value: a channel that changes kind has nothing stored to keep.
  pub fn apply(self, stored: ChannelConfig) -> Result<ChannelConfig, (&'static str, String)> {
    type Fault = (&'static str, String);
    fn keep(field: &'static str, given: Option<String>, stored: Option<String>) -> Result<String, Fault> {
      let what = if field == "routingKey" { "routing key" } else { "URL" };
      given
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or(stored)
        .ok_or_else(|| (field, format!("enter the {what}")))
    }
    let stored_url = |stored: &ChannelConfig, kind: ChannelKind| match stored {
      ChannelConfig::Slack { webhook_url }
      | ChannelConfig::Discord { webhook_url }
      | ChannelConfig::Teams { webhook_url }
        if stored.kind() == kind =>
      {
        Some(webhook_url.clone())
      },
      _ => None,
    };
    Ok(match self {
      Self::Email { to } => ChannelConfig::Email {
        to: to.into_iter().map(|address| address.trim().to_owned()).collect(),
      },
      Self::Slack { webhook_url } => ChannelConfig::Slack {
        webhook_url: keep("webhookUrl", webhook_url, stored_url(&stored, ChannelKind::Slack))?,
      },
      Self::Discord { webhook_url } => ChannelConfig::Discord {
        webhook_url: keep("webhookUrl", webhook_url, stored_url(&stored, ChannelKind::Discord))?,
      },
      Self::Teams { webhook_url } => ChannelConfig::Teams {
        webhook_url: keep("webhookUrl", webhook_url, stored_url(&stored, ChannelKind::Teams))?,
      },
      Self::Webhook { url, secret } => {
        let (stored_url, stored_secret) = match stored {
          ChannelConfig::Webhook { url, secret } => (Some(url), secret),
          _ => (None, None),
        };
        ChannelConfig::Webhook {
          url: keep("url", url, stored_url)?,
          secret: match secret {
            SecretPatch::Keep => stored_secret,
            SecretPatch::Clear => None,
            SecretPatch::Set(secret) => Some(secret.trim().to_owned()).filter(|s| !s.is_empty()),
          },
        }
      },
      Self::Pagerduty { routing_key } => {
        let stored = match stored {
          ChannelConfig::Pagerduty { routing_key } => Some(routing_key),
          _ => None,
        };
        ChannelConfig::Pagerduty {
          routing_key: keep("routingKey", routing_key, stored)?,
        }
      },
    })
  }
}

/// Everything a message says, assembled at delivery time.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
  /// `opened`, `escalated`, `reminder`, `acknowledged`, `resolved`, `test`,
  /// or, about a private location, `location.offline`,
  /// `location.recovered` and `runner.outdated`.
  pub event: String,
  /// Absent on alerts about a location, which belong to no incident.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub incident_id: Option<Uuid>,
  pub title: String,
  /// `critical`, `major` or `minor`.
  pub severity: String,
  /// Absent for an incident opened by hand without a check.
  pub check_name: Option<String>,
  pub check_id: Option<Uuid>,
  pub project: Option<String>,
  pub organization: String,
  pub error: Option<String>,
  pub cause: Option<String>,
  pub opened_at: DateTime<Utc>,
  pub resolved_at: Option<DateTime<Utc>>,
  pub url: String,
  /// The private location an alert about one names.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub location: Option<String>,
  /// What an incident tool deduplicates on when there is no incident: an
  /// offline alert and the recovery that resolves it share one.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub dedup_key: Option<String>,
}

impl Message {
  fn subject(&self) -> &str {
    self
      .check_name
      .as_deref()
      .or(self.location.as_deref())
      .unwrap_or(&self.title)
  }

  fn dedup_key(&self) -> String {
    self
      .dedup_key
      .clone()
      .or_else(|| self.incident_id.map(|id| id.to_string()))
      .unwrap_or_default()
  }

  fn headline(&self) -> String {
    let subject = self.subject();
    match self.event.as_str() {
      "location.offline" => format!("Location offline: {subject}"),
      "location.recovered" => format!("Location back online: {subject}"),
      "runner.outdated" => format!("Runner outdated: {subject}"),
      "resolved" => format!("Resolved: {subject}"),
      "acknowledged" => format!("Acknowledged: {subject}"),
      "escalated" => format!("Escalated: {subject}"),
      "reminder" => format!("Still open: {subject}"),
      "test" => "Test alert from ferricheck".to_owned(),
      _ if self.check_name.is_none() => format!("Incident: {subject}"),
      _ => format!("Failing: {subject}"),
    }
  }

  /// Where the incident belongs, for the footer of chat messages.
  fn context(&self) -> String {
    match &self.project {
      Some(project) => format!("{} / {project}", self.organization),
      None => self.organization.clone(),
    }
  }

  fn body(&self) -> String {
    let mut text = self.title.clone();
    if self.event != "test" && self.severity != "major" {
      let _ = write!(text, "\nSeverity: {}", self.severity);
    }
    if let Some(cause) = &self.cause {
      let _ = write!(text, "\nLikely cause: {cause}");
    } else if let Some(error) = &self.error {
      let _ = write!(text, "\n{error}");
    }
    if let (Some(resolved), Some(_)) = (self.resolved_at, self.incident_id) {
      let minutes = (resolved - self.opened_at).num_minutes();
      let _ = write!(text, "\nDown for {minutes} min");
    }
    text
  }

  fn color(&self) -> &'static str {
    match self.event.as_str() {
      "resolved" | "location.recovered" => "#16a34a",
      "acknowledged" | "runner.outdated" => "#ca8a04",
      "test" => "#2563eb",
      _ => "#dc2626",
    }
  }
}

pub async fn deliver(
  http: &reqwest::Client,
  mailer: &Mailer,
  config: &ChannelConfig,
  message: &Message,
) -> anyhow::Result<()> {
  match config {
    ChannelConfig::Email { to } => {
      for address in to {
        mailer
          .send(Mail {
            to: address.clone(),
            subject: format!("[{}] {}", message.organization, message.headline()),
            text: format!("{}\n\n{}\n\nOpen: {}", message.headline(), message.body(), message.url),
            html: None,
          })
          .await?;
      }
      Ok(())
    },
    ChannelConfig::Slack { webhook_url } => {
      let payload = json!({
        "text": message.headline(),
        "attachments": [{
          "color": message.color(),
          "blocks": [
            { "type": "section", "text": { "type": "mrkdwn", "text": format!("*<{}|{}>*\n{}", message.url, message.headline(), message.body()) } },
            { "type": "context", "elements": [{ "type": "mrkdwn", "text": message.context() }] }
          ]
        }]
      });
      post(http, webhook_url, &payload).await
    },
    ChannelConfig::Discord { webhook_url } => {
      let color = u32::from_str_radix(message.color().trim_start_matches('#'), 16).unwrap_or(0);
      let payload = json!({
        "embeds": [{ "title": message.headline(), "url": message.url, "description": message.body(), "color": color,
                     "footer": { "text": message.context() } }]
      });
      post(http, webhook_url, &payload).await
    },
    ChannelConfig::Teams { webhook_url } => {
      let payload = json!({
        "type": "message",
        "attachments": [{
          "contentType": "application/vnd.microsoft.card.adaptive",
          "content": {
            "type": "AdaptiveCard", "version": "1.4",
            "body": [
              { "type": "TextBlock", "size": "Medium", "weight": "Bolder", "text": message.headline() },
              { "type": "TextBlock", "wrap": true, "text": message.body() }
            ],
            "actions": [{ "type": "Action.OpenUrl", "title": "Open", "url": message.url }]
          }
        }]
      });
      post(http, webhook_url, &payload).await
    },
    ChannelConfig::Webhook { url, secret } => {
      let body = serde_json::to_vec(message)?;
      let mut request = http.post(url).header("content-type", "application/json");
      if let Some(secret) = secret {
        request = request.header("x-ferricheck-signature", sign(secret, Utc::now().timestamp(), &body)?);
      }
      let response = request.body(body).send().await?;
      if !response.status().is_success() {
        bail!("webhook answered {}", response.status());
      }
      Ok(())
    },
    ChannelConfig::Pagerduty { routing_key } => {
      let action = match message.event.as_str() {
        "resolved" | "location.recovered" => "resolve",
        "acknowledged" => "acknowledge",
        _ => "trigger",
      };
      let severity = match message.severity.as_str() {
        "critical" => "critical",
        "minor" => "warning",
        _ => "error",
      };
      let payload = json!({
        "routing_key": routing_key,
        "event_action": action,
        "dedup_key": message.dedup_key(),
        "payload": {
          "summary": message.title,
          "source": message.subject(),
          "severity": severity,
          "custom_details": { "error": message.error, "cause": message.cause, "project": message.project },
        },
        "links": [{ "href": message.url, "text": "Open in ferricheck" }],
      });
      post(http, "https://events.pagerduty.com/v2/enqueue", &payload).await
    },
  }
}

async fn post(http: &reqwest::Client, url: &str, payload: &serde_json::Value) -> anyhow::Result<()> {
  let response = http.post(url).json(payload).send().await.context("sending")?;
  let status = response.status();
  if !status.is_success() {
    let body = response.text().await.unwrap_or_default();
    bail!("{status}: {}", body.chars().take(300).collect::<String>());
  }
  Ok(())
}

/// `t=<unix>,v1=<hex>`, the HMAC over `"<unix>.<body>"`, so a receiver can
/// reject replays by the timestamp as well as forgeries by the signature.
pub fn sign(secret: &str, timestamp: i64, body: &[u8]) -> anyhow::Result<String> {
  let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).context("HMAC key")?;
  mac.update(timestamp.to_string().as_bytes());
  mac.update(b".");
  mac.update(body);
  Ok(format!("t={timestamp},v1={}", hex::encode(mac.finalize().into_bytes())))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn validates_channels() {
    assert!(
      ChannelConfig::Email {
        to: vec!["ops@example.com".into()]
      }
      .validate()
      .is_ok()
    );
    assert!(
      ChannelConfig::Email {
        to: vec!["nope".into()]
      }
      .validate()
      .is_err()
    );
    assert!(
      ChannelConfig::Slack {
        webhook_url: "http://hooks.example.com/x".into()
      }
      .validate()
      .is_err()
    );
    assert!(
      ChannelConfig::Slack {
        webhook_url: "https://hooks.example.com/x".into()
      }
      .validate()
      .is_ok()
    );
    assert!(
      ChannelConfig::Pagerduty {
        routing_key: "short".into()
      }
      .validate()
      .is_err()
    );
  }

  #[test]
  fn summaries_hide_secrets() {
    let webhook = ChannelConfig::Webhook {
      url: "https://example.com/hook?token=abc".into(),
      secret: Some("s".into()),
    };
    assert_eq!(webhook.summary(), "example.com, signed");
    let pd = ChannelConfig::Pagerduty {
      routing_key: "a".repeat(28) + "wxyz",
    };
    assert_eq!(pd.summary(), "routing key …wxyz");
  }

  #[test]
  fn patches_keep_credentials_they_leave_out() {
    let stored = ChannelConfig::Webhook {
      url: "https://example.com/hook?token=abc".into(),
      secret: Some("s3cret".into()),
    };
    assert_eq!(
      ChannelSettings::from(&stored),
      ChannelSettings::Webhook { signed: true },
      "the browser learns a secret is set, not what it is"
    );
    let patch = |json: serde_json::Value| serde_json::from_value::<ChannelPatch>(json).unwrap();

    let kept = patch(json!({ "kind": "webhook" })).apply(stored.clone()).unwrap();
    assert!(
      matches!(&kept, ChannelConfig::Webhook { url, secret: Some(s) } if url.ends_with("token=abc") && s == "s3cret")
    );
    let unsigned = patch(json!({ "kind": "webhook", "secret": null }))
      .apply(stored.clone())
      .unwrap();
    assert!(matches!(unsigned, ChannelConfig::Webhook { secret: None, .. }));
    let moved = patch(json!({ "kind": "webhook", "url": "https://example.com/v2" }))
      .apply(stored.clone())
      .unwrap();
    assert!(
      matches!(&moved, ChannelConfig::Webhook { url, secret: Some(_) } if url == "https://example.com/v2"),
      "a new URL keeps the secret"
    );

    assert_eq!(
      patch(json!({ "kind": "slack" })).apply(stored).unwrap_err().0,
      "webhookUrl",
      "a channel changing kind has no stored URL to keep"
    );
    let slack = ChannelConfig::Slack {
      webhook_url: "https://hooks.example.com/a".into(),
    };
    assert_eq!(
      patch(json!({ "kind": "discord" })).apply(slack).unwrap_err().0,
      "webhookUrl",
      "nor does a Slack URL become a Discord one"
    );
  }

  #[test]
  fn signature_is_stable() {
    let signature = sign("secret", 1_700_000_000, b"{}").unwrap();
    assert!(signature.starts_with("t=1700000000,v1="));
    assert_eq!(signature, sign("secret", 1_700_000_000, b"{}").unwrap());
    assert_ne!(signature, sign("other", 1_700_000_000, b"{}").unwrap());
  }
}
