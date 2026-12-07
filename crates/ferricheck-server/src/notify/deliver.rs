//! How a notification reaches each kind of channel, and what the far end
//! answered. Incident management targets each get the incident id as their
//! deduplication key, so opening, acknowledging and resolving land on one
//! alert there.

use ferricheck_core::text::fit;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use rand::RngExt;
use serde_json::{Value, json};
use sha2::Sha256;
use uuid::Uuid;

use crate::mail::{Mail, Mailer};
use crate::notify::channels::{ChannelConfig, Message};

/// The clients a delivery goes out through.
#[derive(Clone, Copy)]
pub struct Outbound<'a> {
  /// Refuses private addresses unless the server allows them.
  pub http: &'a crate::egress::Egress,
  pub mailer: &'a Mailer,
  /// Replaces the fixed hosts of `PagerDuty`, JSM and incident.io with
  /// `{base}/{vendor}`, for tests against a stand-in.
  pub vendor_base: Option<&'a url::Url>,
}

impl Outbound<'_> {
  fn vendor(&self, vendor: &str, host: &str, path: &str) -> String {
    match self.vendor_base {
      Some(base) => format!("{}/{vendor}{path}", base.as_str().trim_end_matches('/')),
      None => format!("{host}{path}"),
    }
  }
}

/// What goes out: an incident message, or a webhook event already shaped
/// as `{ type, timestamp, data }`.
#[derive(Debug, Clone)]
pub enum Payload {
  Incident(Box<Message>),
  Event(Value),
}

#[derive(Debug, Clone)]
pub struct Envelope {
  /// The message's id: `webhook-id`, the same on every retry and replay.
  pub id: Uuid,
  pub payload: Payload,
  /// What this channel created for the incident before (a Jira issue key).
  pub link: Option<String>,
}

/// What the receiving end answered.
#[derive(Debug, Clone, Default)]
pub struct Receipt {
  pub status: Option<u16>,
  pub latency_ms: Option<u32>,
  /// The start of the response body, or why nothing was sent.
  pub excerpt: Option<String>,
  /// Something this delivery created that later ones must update.
  pub link: Option<String>,
  /// Nothing was sent, on purpose: the excerpt says why.
  pub skipped: bool,
}

impl Receipt {
  #[must_use]
  pub fn skipped(why: &str) -> Self {
    Self {
      excerpt: Some(why.to_owned()),
      skipped: true,
      ..Self::default()
    }
  }
}

#[derive(Debug)]
pub struct Failure {
  pub receipt: Receipt,
  pub message: String,
  /// The endpoint answered `410 Gone`: it is never coming back.
  pub gone: bool,
  /// The endpoint asked to wait this many seconds.
  pub retry_after: Option<u64>,
}

impl Failure {
  fn plain(message: impl Into<String>) -> Self {
    Self {
      receipt: Receipt::default(),
      message: message.into(),
      gone: false,
      retry_after: None,
    }
  }
}

const EXCERPT: usize = 500;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_JIRA_KEY_LEN: usize = 64;

/// Sends the request and reads what came back. Redirects count as
/// failures: the client never follows them.
pub(crate) async fn send(request: crate::egress::RequestBuilder) -> Result<Receipt, Failure> {
  send_with_body(request).await.map(|(receipt, _)| receipt)
}

async fn send_with_body(request: crate::egress::RequestBuilder) -> Result<(Receipt, String), Failure> {
  let started = Instant::now();
  let response = request
    .send()
    .await
    .map_err(|error| Failure::plain(format!("sending: {error}")))?;
  let status = response.status();
  let retry_after = response
    .headers()
    .get(reqwest::header::RETRY_AFTER)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.trim().parse::<u64>().ok());
  let body = crate::egress::Egress::read_limited_lossy_utf8(response, MAX_RESPONSE_BYTES)
    .await
    .map_or_default(|(text, _)| text);
  let receipt = Receipt {
    status: Some(status.as_u16()),
    latency_ms: Some(u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)),
    excerpt: Some(body.chars().take(EXCERPT).collect()).filter(|text: &String| !text.is_empty()),
    link: None,
    skipped: false,
  };
  if status.is_success() {
    return Ok((receipt, body));
  }
  let detail: String = body.chars().take(300).collect();
  Err(Failure {
    message: if detail.is_empty() {
      format!("answered {status}")
    } else {
      format!("answered {status}: {detail}")
    },
    gone: status == reqwest::StatusCode::GONE,
    retry_after,
    receipt,
  })
}

/// A Standard Webhooks secret is `whsec_` and base64; anything else signs
/// with its own bytes.
fn signing_key(secret: &str) -> Vec<u8> {
  secret
    .strip_prefix("whsec_")
    .and_then(|encoded| STANDARD.decode(encoded).ok())
    .unwrap_or_else(|| secret.as_bytes().to_vec())
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
  // HMAC takes a key of any length, so this cannot fail.
  let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap_or_else(|_| unreachable!());
  for part in parts {
    mac.update(part);
  }
  mac.finalize().into_bytes().to_vec()
}

/// `t=<unix>,v1=<hex>`, the HMAC over `"<unix>.<body>"`, so a receiver can
/// reject replays by the timestamp as well as forgeries by the signature.
#[must_use]
pub fn sign(secret: &str, timestamp: i64, body: &[u8]) -> String {
  legacy_signature(&[secret], timestamp, body)
}

/// The legacy header with one `v1` per secret in use.
fn legacy_signature(secrets: &[&str], timestamp: i64, body: &[u8]) -> String {
  let stamp = timestamp.to_string();
  let mut header = format!("t={stamp}");
  for secret in secrets {
    let digest = mac(secret.as_bytes(), &[stamp.as_bytes(), b".", body]);
    header.push_str(",v1=");
    header.push_str(&hex::encode(digest));
  }
  header
}

/// `webhook-signature`: `v1,<base64>` per secret in use, space separated,
/// over `"<id>.<timestamp>.<body>"`.
#[must_use]
pub fn standard_signature(secrets: &[&str], id: &str, timestamp: i64, body: &[u8]) -> String {
  let stamp = timestamp.to_string();
  secrets
    .iter()
    .map(|secret| {
      let digest = mac(
        &signing_key(secret),
        &[id.as_bytes(), b".", stamp.as_bytes(), b".", body],
      );
      format!("v1,{}", STANDARD.encode(digest))
    })
    .collect::<Vec<_>>()
    .join(" ")
}

/// A new Standard Webhooks secret: 32 random bytes.
#[must_use]
pub fn new_secret() -> String {
  let bytes: [u8; 32] = rand::rng().random();
  format!("whsec_{}", STANDARD.encode(bytes))
}

/// A message to a chat room: Slack's blocks, Discord's embed or a Teams
/// card, each linking to the incident and, while it is open, to respond.
async fn chat(out: Outbound<'_>, config: &ChannelConfig, message: &Message) -> Result<Receipt, Failure> {
  match config {
    ChannelConfig::Slack { webhook_url } => {
      let payload = json!({
        "text": message.headline(),
        "attachments": [{
          "color": message.color(),
          "blocks": [
            { "type": "section", "text": { "type": "mrkdwn", "text": format!("*<{}|{}>*\n{}", message.url, message.headline(), message.body()) } },
            { "type": "context", "elements": [{ "type": "mrkdwn", "text": match &message.respond_url {
              Some(respond) => format!("{} · <{respond}|Acknowledge or resolve>", message.context()),
              None => message.context(),
            } }] }
          ]
        }]
      });
      send(out.http.post(webhook_url).json(&payload)).await
    },
    ChannelConfig::Discord { webhook_url } => {
      let color = u32::from_str_radix(message.color().trim_start_matches('#'), 16).unwrap_or(0);
      let payload = json!({
        "embeds": [{ "title": message.headline(), "url": message.url, "color": color,
                     "description": match &message.respond_url {
                       Some(respond) => format!("{}\n\n[Acknowledge or resolve]({respond})", message.body()),
                       None => message.body(),
                     },
                     "footer": { "text": message.context() } }]
      });
      send(out.http.post(webhook_url).json(&payload)).await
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
            "actions": std::iter::once(json!({ "type": "Action.OpenUrl", "title": "Open", "url": message.url }))
              .chain(message.respond_url.as_ref().map(|respond| {
                json!({ "type": "Action.OpenUrl", "title": "Acknowledge or resolve", "url": respond })
              }))
              .collect::<Vec<_>>()
          }
        }]
      });
      send(out.http.post(webhook_url).json(&payload)).await
    },
    _ => Err(Failure::plain("not a chat channel")),
  }
}

/// The body a webhook receives for an incident: the message as it always
/// was, plus the event's `type` and `timestamp`.
fn incident_body(message: &Message) -> Value {
  let mut body = serde_json::to_value(message).unwrap_or_default();
  body["type"] = Value::String(if message.event == "test" {
    "test".to_owned()
  } else {
    format!("incident.{}", message.event)
  });
  body["timestamp"] = json!(Utc::now());
  body
}

pub async fn deliver(out: Outbound<'_>, config: &ChannelConfig, envelope: &Envelope) -> Result<Receipt, Failure> {
  let message = match (&envelope.payload, config) {
    (Payload::Event(body), ChannelConfig::Webhook { .. }) => return webhook(out, config, envelope, body).await,
    (Payload::Event(_), _) => return Err(Failure::plain("only webhooks take this event")),
    (Payload::Incident(message), _) => message,
  };
  match config {
    ChannelConfig::Email { to } => {
      for address in to {
        out
          .mailer
          .send(Mail {
            to: address.clone(),
            subject: format!("[{}] {}", message.organization, message.headline()),
            text: match &message.respond_url {
              Some(respond) => format!(
                "{}\n\n{}\n\nAcknowledge or resolve: {respond}\nOpen: {}",
                message.headline(),
                message.body(),
                message.url
              ),
              None => format!("{}\n\n{}\n\nOpen: {}", message.headline(), message.body(), message.url),
            },
            html: None,
          })
          .await
          .map_err(|error| Failure::plain(format!("{error:#}")))?;
      }
      Ok(Receipt::default())
    },
    ChannelConfig::Slack { .. } | ChannelConfig::Discord { .. } | ChannelConfig::Teams { .. } => {
      chat(out, config, message).await
    },
    ChannelConfig::Webhook { .. } => webhook(out, config, envelope, &incident_body(message)).await,
    ChannelConfig::Pagerduty { routing_key, .. } => {
      let action = pagerduty_event_action(message);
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
        "links": [{ "href": message.url, "text": "Incident in ferricheck" }],
      });
      let url = out.vendor("pagerduty", "https://events.pagerduty.com", "/v2/enqueue");
      send(out.http.post(url).json(&payload)).await
    },
    ChannelConfig::Jsm { api_key, .. } => jsm(out, api_key, message).await,
    ChannelConfig::IncidentIo {
      alert_source_config_id,
      token,
      ..
    } => incident_io(out, alert_source_config_id, token, message).await,
    ChannelConfig::Servicenow {
      instance_url,
      username,
      password,
    } => servicenow(out, instance_url, username, password, message).await,
    ChannelConfig::Jira { .. } => jira(out, config, message, envelope.link.as_deref()).await,
  }
}

async fn webhook(
  out: Outbound<'_>,
  config: &ChannelConfig,
  envelope: &Envelope,
  body: &Value,
) -> Result<Receipt, Failure> {
  let ChannelConfig::Webhook {
    url,
    secret,
    previous_secret,
    previous_until,
  } = config
  else {
    return Err(Failure::plain("not a webhook"));
  };
  let body = serde_json::to_vec(body).map_err(|error| Failure::plain(error.to_string()))?;
  let id = envelope.id.to_string();
  let timestamp = Utc::now().timestamp();
  let mut request = out
    .http
    .post(url)
    .header("content-type", "application/json")
    .header("webhook-id", &id)
    .header("webhook-timestamp", timestamp.to_string());
  if let Some(secret) = secret {
    let mut secrets = vec![secret.as_str()];
    if let Some(previous) = previous_secret
      && previous_until.is_some_and(|until| until > Utc::now())
    {
      secrets.push(previous);
    }
    request = request
      .header("webhook-signature", standard_signature(&secrets, &id, timestamp, &body))
      .header("x-ferricheck-signature", legacy_signature(&secrets, timestamp, &body));
  }
  send(request.body(body)).await
}

/// Jira Service Management alerts: created with the incident id as the
/// alias, then acknowledged and closed by that alias. Every call is queued
/// on their side and answers 202, so the outbox sends an incident's events
/// to a channel strictly in order.
async fn jsm(out: Outbound<'_>, api_key: &str, message: &Message) -> Result<Receipt, Failure> {
  let base = out.vendor("jsm", "https://api.atlassian.com", "/jsm/ops/integration/v2/alerts");
  let alias = message.dedup_key();
  let auth = format!("GenieKey {api_key}");
  let request = if message.event == "acknowledged" {
    out
      .http
      .post(format!("{base}/{alias}/acknowledge?identifierType=alias"))
      .json(&json!({ "source": "ferricheck", "user": "ferricheck", "note": "Acknowledged in ferricheck" }))
  } else if message.is_resolved() {
    let note = match message.minutes_down() {
      Some(minutes) => format!("Resolved in ferricheck after {minutes} min"),
      None => "Resolved in ferricheck".to_owned(),
    };
    out
      .http
      .post(format!("{base}/{alias}/close?identifierType=alias"))
      .json(&json!({ "source": "ferricheck", "user": "ferricheck", "note": note }))
  } else {
    // A repeated create with the same alias only counts up on the open
    // alert, so escalations and reminders cannot open a second one.
    let priority = match message.severity.as_str() {
      "critical" => "P1",
      "minor" => "P3",
      _ => "P2",
    };
    let mut details = serde_json::Map::new();
    details.insert("url".into(), json!(message.url));
    details.insert("organization".into(), json!(message.organization));
    for (key, value) in [
      ("project", &message.project),
      ("error", &message.error),
      ("cause", &message.cause),
    ] {
      if let Some(value) = value {
        details.insert(key.into(), json!(fit(value, 1000)));
      }
    }
    out.http.post(&base).json(&json!({
      "message": fit(&message.headline(), 130),
      "alias": alias,
      "description": fit(&format!("{}\n\n{}", message.body(), message.url), 15_000),
      "priority": priority,
      "source": "ferricheck",
      "entity": fit(message.subject(), 512),
      "tags": ["ferricheck", message.severity],
      "details": details,
    }))
  };
  send(request.header("authorization", auth)).await
}

fn pagerduty_event_action(message: &Message) -> &'static str {
  if message.is_resolved() {
    "resolve"
  } else if message.event == "acknowledged" {
    "acknowledge"
  } else {
    "trigger"
  }
}

fn incident_io_status(message: &Message) -> Option<&'static str> {
  if message.is_resolved() {
    Some("resolved")
  } else if message.event == "acknowledged" {
    None
  } else {
    Some("firing")
  }
}

/// An incident.io HTTP alert source: `firing` until `resolved`, both under
/// the incident id as the deduplication key. It has no acknowledged state.
async fn incident_io(out: Outbound<'_>, config_id: &str, token: &str, message: &Message) -> Result<Receipt, Failure> {
  let Some(status) = incident_io_status(message) else {
    return Ok(Receipt::skipped("incident.io alerts have no acknowledged state"));
  };
  let url = out.vendor(
    "incident_io",
    "https://api.incident.io",
    &format!("/v2/alert_events/http/{config_id}"),
  );
  let payload = json!({
    "title": message.headline(),
    "status": status,
    "deduplication_key": message.dedup_key(),
    "description": message.body(),
    "source_url": message.url,
    "metadata": {
      "severity": message.severity,
      "check": message.check_name,
      "project": message.project,
      "organization": message.organization,
      "error": message.error,
      "cause": message.cause,
    },
  });
  send(out.http.post(url).bearer_auth(token).json(&payload)).await
}

/// `ServiceNow` Event Management: one event per change under the incident
/// id as `message_key`, which binds them to one alert; severity 0 (Clear)
/// closes it. Acknowledgement happens on the alert in `ServiceNow` itself.
async fn servicenow(
  out: Outbound<'_>,
  instance: &str,
  username: &str,
  password: &str,
  message: &Message,
) -> Result<Receipt, Failure> {
  let severity = if message.event == "acknowledged" {
    return Ok(Receipt::skipped("ServiceNow alerts are acknowledged in ServiceNow"));
  } else if message.is_resolved() {
    "0"
  } else {
    match message.severity.as_str() {
      "critical" => "1",
      "minor" => "3",
      _ => "2",
    }
  };
  // additional_info takes string values only.
  let mut info = serde_json::Map::new();
  info.insert("url".into(), json!(message.url));
  info.insert("organization".into(), json!(message.organization));
  info.insert("severity".into(), json!(message.severity));
  for (key, value) in [
    ("project", &message.project),
    ("error", &message.error),
    ("cause", &message.cause),
  ] {
    if let Some(value) = value {
      info.insert(key.into(), json!(fit(value, 1000)));
    }
  }
  let mut record = json!({
    "source": "ferricheck",
    "event_class": "ferricheck",
    "type": "Synthetic check",
    "resource": fit(message.subject(), 100),
    "metric_name": "availability",
    "message_key": message.dedup_key(),
    "severity": severity,
    "description": fit(&format!("{}\n{}", message.body(), message.url), 4000),
    "time_of_event": Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    "additional_info": info,
  });
  if severity == "0" {
    record["resolution_state"] = json!("Closing");
  }
  let url = format!("{}/api/global/em/jsonv2", instance.trim_end_matches('/'));
  send(
    out
      .http
      .post(url)
      .basic_auth(username, Some(password))
      .header("accept", "application/json")
      .json(&json!({ "records": [record] })),
  )
  .await
}

/// An Atlassian Document Format document of plain paragraphs.
fn adf(paragraphs: &[String]) -> Value {
  let content: Vec<Value> = paragraphs
    .iter()
    .filter(|text| !text.is_empty())
    .map(|text| json!({ "type": "paragraph", "content": [{ "type": "text", "text": text }] }))
    .collect();
  json!({ "type": "doc", "version": 1, "content": content })
}

/// One Jira issue per incident: created when it opens (its key kept as the
/// channel's link to the incident), commented on when it is acknowledged
/// and resolved, and moved through the configured transition on
/// resolution.
async fn jira(
  out: Outbound<'_>,
  config: &ChannelConfig,
  message: &Message,
  link: Option<&str>,
) -> Result<Receipt, Failure> {
  let ChannelConfig::Jira {
    site_url,
    email,
    api_token,
    project_key,
    issue_type,
    resolve_transition_id,
  } = config
  else {
    return Err(Failure::plain("not a Jira channel"));
  };
  let api = format!("{}/rest/api/3", site_url.trim_end_matches('/'));
  let request = |method: reqwest::Method, path: String| {
    out
      .http
      .request(method, format!("{api}{path}"))
      .basic_auth(email, Some(api_token))
      .header("accept", "application/json")
  };
  match (message.event.as_str(), link) {
    ("opened" | "test", None) => {
      let mut labels = vec!["ferricheck".to_owned()];
      if message.event == "test" {
        labels.push("ferricheck-test".to_owned());
      }
      let fields = json!({
        "fields": {
          "project": { "key": project_key },
          "issuetype": { "name": issue_type },
          "summary": fit(&message.headline(), 255),
          "description": adf(&[
            message.title.clone(),
            message.cause.clone().or_else(|| message.error.clone()).unwrap_or_default(),
            format!("Severity: {}", message.severity),
            format!("Open in ferricheck: {}", message.url),
          ]),
          "labels": labels,
        }
      });
      let (mut receipt, body) =
        send_with_body(request(reqwest::Method::POST, "/issue".to_owned()).json(&fields)).await?;
      receipt.link = parse_jira_issue_key(&body);
      Ok(receipt)
    },
    ("opened" | "test", Some(_)) => Ok(Receipt::skipped("the incident already has its issue")),
    ("acknowledged", Some(key)) => {
      if !is_valid_jira_key(key) {
        return Err(Failure::plain("invalid Jira issue key"));
      }
      let body = json!({ "body": adf(&["Acknowledged in ferricheck.".to_owned()]) });
      send(request(reqwest::Method::POST, format!("/issue/{key}/comment")).json(&body)).await
    },
    (_, Some(key)) if message.is_resolved() => {
      if !is_valid_jira_key(key) {
        return Err(Failure::plain("invalid Jira issue key"));
      }
      let note = match message.minutes_down() {
        Some(minutes) => format!("Resolved in ferricheck after {minutes} min."),
        None => "Resolved in ferricheck.".to_owned(),
      };
      let body = json!({ "body": adf(&[note]) });
      let commented = send(request(reqwest::Method::POST, format!("/issue/{key}/comment")).json(&body)).await?;
      match resolve_transition_id {
        Some(transition) => {
          let body = json!({ "transition": { "id": transition } });
          send(request(reqwest::Method::POST, format!("/issue/{key}/transitions")).json(&body)).await
        },
        None => Ok(commented),
      }
    },
    (_, None) => Ok(Receipt::skipped("no issue was created for this incident")),
    _ => Ok(Receipt::skipped("escalations and reminders do not change the issue")),
  }
}

fn is_valid_jira_key(key: &str) -> bool {
  !key.is_empty()
    && key.len() <= MAX_JIRA_KEY_LEN
    && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn parse_jira_issue_key(body: &str) -> Option<String> {
  serde_json::from_str::<Value>(body)
    .ok()
    .and_then(|created| created["key"].as_str().map(str::to_owned))
    .filter(|key| is_valid_jira_key(key))
}

/// How long to wait before the next attempt: exponential from 30 s, or
/// longer when the endpoint asked for it, at most a day.
#[must_use]
pub fn backoff(attempts: i16, asked: Option<u64>) -> Duration {
  let exponential = 30_u64 << (attempts.clamp(1, 8) - 1);
  Duration::from_secs(asked.map_or(exponential, |asked| asked.max(exponential)).min(86_400))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn signature_is_stable() {
    let signature = sign("secret", 1_700_000_000, b"{}");
    assert!(signature.starts_with("t=1700000000,v1="));
    assert_eq!(signature, sign("secret", 1_700_000_000, b"{}"));
    assert_ne!(signature, sign("other", 1_700_000_000, b"{}"));
  }

  /// The example from the Standard Webhooks specification's reference
  /// libraries: this id, timestamp, body and secret sign to this value.
  #[test]
  fn standard_signatures_match_the_spec() {
    let secret = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
    let id = "msg_p5jXN8AQM9LWM0D4loKWxJek";
    let body = br#"{"test": 2432232314}"#;
    assert_eq!(
      standard_signature(&[secret], id, 1_614_265_330, body),
      "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE="
    );
    let both = standard_signature(&[secret, "whsec_c2Vjb25k"], id, 1_614_265_330, body);
    assert_eq!(both.split(' ').count(), 2, "{both}");
    assert!(new_secret().starts_with("whsec_"));
    assert_eq!(signing_key(&new_secret()).len(), 32);
  }

  #[test]
  fn backoff_grows_and_honours_retry_after() {
    assert_eq!(backoff(1, None), Duration::from_secs(30));
    assert_eq!(backoff(3, None), Duration::from_secs(120));
    assert_eq!(backoff(1, Some(600)), Duration::from_secs(600));
    assert_eq!(backoff(1, Some(10_000_000)), Duration::from_hours(24));
  }

  #[test]
  fn jira_issue_key_validation_and_full_body_parsing() {
    assert!(is_valid_jira_key("OPS-123"));
    assert!(is_valid_jira_key("TEAM_A-42"));
    assert!(is_valid_jira_key(&"A".repeat(MAX_JIRA_KEY_LEN)));

    for bad in [
      "",
      "../admin?x=1",
      "OPS/123",
      "OPS-123?expand=all",
      "OPS-123#frag",
      "OPS 123",
      "OPS.123",
      &"A".repeat(MAX_JIRA_KEY_LEN + 1),
    ] {
      assert!(!is_valid_jira_key(bad), "expected rejection for {bad:?}");
      let body = json!({ "key": bad }).to_string();
      assert_eq!(parse_jira_issue_key(&body), None, "expected None for {bad:?}");
    }

    // Response body longer than EXCERPT (500 chars) still parses valid key.
    let large_body = json!({
      "padding": "x".repeat(EXCERPT + 200),
      "key": "OPS-123"
    })
    .to_string();
    assert!(large_body.len() > EXCERPT);
    assert_eq!(parse_jira_issue_key(&large_body).as_deref(), Some("OPS-123"));
  }

  #[test]
  fn slo_burn_rate_resolved_resolves_across_channels() {
    let now = Utc::now();
    let make = |event: &str| Message {
      event: event.to_owned(),
      incident_id: None,
      title: "SLO burn rate recovered: Payments API".to_owned(),
      severity: "critical".to_owned(),
      check_name: Some("Payments API".to_owned()),
      check_id: None,
      project: Some("Payments".to_owned()),
      organization: "Acme".to_owned(),
      error: None,
      cause: Some("Target 99.900%, burn rate 0.00x, error budget remaining 94.0%".to_owned()),
      opened_at: now,
      resolved_at: Some(now),
      url: "https://app.example.com/acme/payments/slos".to_owned(),
      location: None,
      tunnel: None,
      suite: None,
      dedup_key: Some("slo:01941234".to_owned()),
      respond_url: None,
    };

    let resolved = make("slo.burn_rate.resolved");
    assert!(resolved.is_resolved());
    assert_eq!(pagerduty_event_action(&resolved), "resolve");
    assert_eq!(incident_io_status(&resolved), Some("resolved"));
    assert_eq!(resolved.color(), "#16a34a");
    assert_eq!(resolved.headline(), "SLO burn rate recovered: Payments API");
    assert!(crate::notify::phone::text_of(&resolved, "1234").starts_with("ferricheck: resolved,"));

    let firing = make("slo.burn_rate.firing");
    assert!(!firing.is_resolved());
    assert_eq!(pagerduty_event_action(&firing), "trigger");
    assert_eq!(incident_io_status(&firing), Some("firing"));
    assert_eq!(firing.color(), "#dc2626");
    assert_eq!(firing.headline(), "SLO burn rate alert: Payments API");
  }
}
