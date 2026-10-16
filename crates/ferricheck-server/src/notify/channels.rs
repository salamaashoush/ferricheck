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

/// Everything a message says, assembled at delivery time.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
  /// `opened`, `acknowledged`, `resolved`, `test`.
  pub event: String,
  pub incident_id: Uuid,
  pub title: String,
  pub check_name: String,
  pub check_id: Uuid,
  pub project: String,
  pub organization: String,
  pub error: Option<String>,
  pub cause: Option<String>,
  pub opened_at: DateTime<Utc>,
  pub resolved_at: Option<DateTime<Utc>>,
  pub url: String,
}

impl Message {
  fn headline(&self) -> String {
    match self.event.as_str() {
      "resolved" => format!("Resolved: {}", self.check_name),
      "acknowledged" => format!("Acknowledged: {}", self.check_name),
      "test" => "Test alert from ferricheck".to_owned(),
      _ => format!("Failing: {}", self.check_name),
    }
  }

  fn body(&self) -> String {
    let mut text = self.title.clone();
    if let Some(cause) = &self.cause {
      let _ = write!(text, "\nLikely cause: {cause}");
    } else if let Some(error) = &self.error {
      let _ = write!(text, "\n{error}");
    }
    if let Some(resolved) = self.resolved_at {
      let minutes = (resolved - self.opened_at).num_minutes();
      let _ = write!(text, "\nDown for {minutes} min");
    }
    text
  }

  fn color(&self) -> &'static str {
    match self.event.as_str() {
      "resolved" => "#16a34a",
      "acknowledged" => "#ca8a04",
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
            { "type": "context", "elements": [{ "type": "mrkdwn", "text": format!("{} / {}", message.organization, message.project) }] }
          ]
        }]
      });
      post(http, webhook_url, &payload).await
    },
    ChannelConfig::Discord { webhook_url } => {
      let color = u32::from_str_radix(message.color().trim_start_matches('#'), 16).unwrap_or(0);
      let payload = json!({
        "embeds": [{ "title": message.headline(), "url": message.url, "description": message.body(), "color": color,
                     "footer": { "text": format!("{} / {}", message.organization, message.project) } }]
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
        "resolved" => "resolve",
        "acknowledged" => "acknowledge",
        _ => "trigger",
      };
      let payload = json!({
        "routing_key": routing_key,
        "event_action": action,
        "dedup_key": message.incident_id.to_string(),
        "payload": {
          "summary": message.title,
          "source": message.check_name,
          "severity": "critical",
          "custom_details": { "error": message.error, "cause": message.cause, "project": message.project },
        },
        "links": [{ "href": message.url, "text": "Incident in ferricheck" }],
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
  fn signature_is_stable() {
    let signature = sign("secret", 1_700_000_000, b"{}").unwrap();
    assert!(signature.starts_with("t=1700000000,v1="));
    assert_eq!(signature, sign("secret", 1_700_000_000, b"{}").unwrap());
    assert_ne!(signature, sign("other", 1_700_000_000, b"{}").unwrap());
  }
}
