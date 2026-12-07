//! What each kind of alert channel needs: its stored configuration, what
//! the browser may see of it, how an edit applies, and the message every
//! kind is built from.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use ferricheck_core::ChannelKind;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
  /// Signed as Standard Webhooks (`webhook-id`, `webhook-timestamp`,
  /// `webhook-signature: v1,<base64>`) and, for receivers written against
  /// it before, `X-Ferricheck-Signature: t=<unix>,v1=<hex>`.
  Webhook {
    url: String,
    #[serde(default)]
    secret: Option<String>,
    /// The secret a rotation replaced, still signing until `previousUntil`.
    #[serde(default, rename = "previousSecret")]
    #[schema(ignore)]
    previous_secret: Option<String>,
    #[serde(default, rename = "previousUntil")]
    #[schema(ignore)]
    previous_until: Option<DateTime<Utc>>,
  },
  Pagerduty {
    #[serde(rename = "routingKey")]
    routing_key: String,
    /// What the tool signs acknowledgements and resolutions it sends back
    /// with; none takes nothing back.
    #[serde(default, rename = "inboundSecret", skip_serializing_if = "Option::is_none")]
    inbound_secret: Option<String>,
  },
  /// Jira Service Management alerts, through an API integration's key.
  Jsm {
    #[serde(rename = "apiKey")]
    api_key: String,
    /// What the tool signs acknowledgements and resolutions it sends back
    /// with; none takes nothing back.
    #[serde(default, rename = "inboundSecret", skip_serializing_if = "Option::is_none")]
    inbound_secret: Option<String>,
  },
  /// An incident.io HTTP alert source.
  IncidentIo {
    #[serde(rename = "alertSourceConfigId")]
    alert_source_config_id: String,
    /// The alert source's secret.
    token: String,
    /// What the tool signs acknowledgements and resolutions it sends back
    /// with; none takes nothing back.
    #[serde(default, rename = "inboundSecret", skip_serializing_if = "Option::is_none")]
    inbound_secret: Option<String>,
  },
  /// `ServiceNow` Event Management, as a user with the `evt_mgmt_integration` role.
  Servicenow {
    /// `https://<instance>.service-now.com`.
    #[serde(rename = "instanceUrl")]
    instance_url: String,
    username: String,
    password: String,
  },
  /// A Jira issue for each incident, commented on as it changes.
  Jira {
    /// `https://<site>.atlassian.net`.
    #[serde(rename = "siteUrl")]
    site_url: String,
    email: String,
    #[serde(rename = "apiToken")]
    api_token: String,
    #[serde(rename = "projectKey")]
    project_key: String,
    #[serde(rename = "issueType", default = "task")]
    issue_type: String,
    /// The workflow transition that closes an issue when its incident
    /// resolves; without it the issue is only commented on.
    #[serde(rename = "resolveTransitionId", default)]
    resolve_transition_id: Option<String>,
  },
}

fn task() -> String {
  "Task".to_owned()
}

/// An input `validate` refused: the field under `config`, and why.
pub type Refusal = (&'static str, String);

/// A required text field no longer than `max` characters.
fn given(field: &'static str, what: &str, value: &str, max: usize) -> Result<(), Refusal> {
  let value = value.trim();
  if value.is_empty() {
    Err((field, format!("enter the {what}")))
  } else if value.chars().count() > max {
    Err((field, format!("the {what} is at most {max} characters")))
  } else {
    Ok(())
  }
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
      Self::Jsm { .. } => ChannelKind::Jsm,
      Self::IncidentIo { .. } => ChannelKind::IncidentIo,
      Self::Servicenow { .. } => ChannelKind::Servicenow,
      Self::Jira { .. } => ChannelKind::Jira,
    }
  }

  /// The customer-supplied URL requests go to, which egress must vet.
  #[must_use]
  pub fn url(&self) -> Option<&str> {
    match self {
      Self::Slack { webhook_url } | Self::Discord { webhook_url } | Self::Teams { webhook_url } => Some(webhook_url),
      Self::Webhook { url, .. } => Some(url),
      Self::Servicenow { instance_url, .. } => Some(instance_url),
      Self::Jira { site_url, .. } => Some(site_url),
      Self::Email { .. } | Self::Pagerduty { .. } | Self::Jsm { .. } | Self::IncidentIo { .. } => None,
    }
  }

  /// The secret an incident tool signs what it sends back with.
  #[must_use]
  pub fn inbound_secret(&self) -> Option<&str> {
    match self {
      Self::Pagerduty { inbound_secret, .. }
      | Self::Jsm { inbound_secret, .. }
      | Self::IncidentIo { inbound_secret, .. } => inbound_secret.as_deref(),
      _ => None,
    }
  }

  pub fn validate(&self) -> Result<(), Refusal> {
    if let Some(secret) = self.inbound_secret()
      && !(16..=500).contains(&secret.trim().len())
    {
      return Err(("inboundSecret", "a signing secret is 16 to 500 characters".to_owned()));
    }
    let https = |field: &'static str, url: &str| -> Result<(), Refusal> {
      let parsed = url::Url::parse(url).map_err(|e| (field, format!("invalid URL: {e}")))?;
      if parsed.scheme() == "https" || matches!(parsed.host_str(), Some("localhost" | "127.0.0.1")) {
        Ok(())
      } else if matches!(field, "url" | "webhookUrl") {
        Err((field, "webhook URLs must use https".to_owned()))
      } else {
        Err((field, "the URL must use https".to_owned()))
      }
    };
    match self {
      Self::Email { to } => {
        if to.is_empty() || to.len() > 20 {
          return Err(("to", "between 1 and 20 recipients".to_owned()));
        }
        for address in to {
          address
            .parse::<lettre::Address>()
            .map_err(|_| ("to", format!("{address} is not an email address")))?;
        }
        Ok(())
      },
      Self::Slack { webhook_url } | Self::Discord { webhook_url } | Self::Teams { webhook_url } => {
        https("webhookUrl", webhook_url)
      },
      Self::Webhook { url, .. } => https("url", url),
      Self::Pagerduty { routing_key, .. } => {
        if routing_key.len() == 32 && routing_key.chars().all(|c| c.is_ascii_alphanumeric()) {
          Ok(())
        } else {
          Err((
            "routingKey",
            "a PagerDuty routing key is 32 letters and digits".to_owned(),
          ))
        }
      },
      Self::Servicenow {
        instance_url,
        username,
        password,
      } => {
        https("instanceUrl", instance_url)?;
        given("username", "user name", username, 100)?;
        given("password", "password", password, 500)
      },
      Self::Jsm { .. } | Self::IncidentIo { .. } | Self::Jira { .. } => self.validate_incident_tool(),
    }
  }

  fn validate_incident_tool(&self) -> Result<(), Refusal> {
    match self {
      Self::Jsm { api_key, .. } => {
        given("apiKey", "API key", api_key, 200)?;
        if api_key.chars().any(char::is_whitespace) {
          return Err(("apiKey", "an API key has no spaces".to_owned()));
        }
        Ok(())
      },
      Self::IncidentIo {
        alert_source_config_id,
        token,
        ..
      } => {
        given("alertSourceConfigId", "alert source ID", alert_source_config_id, 64)?;
        if !alert_source_config_id.chars().all(|c| c.is_ascii_alphanumeric()) {
          return Err((
            "alertSourceConfigId",
            "the alert source ID is letters and digits, as in its URL".to_owned(),
          ));
        }
        given("token", "alert source secret", token, 500)
      },
      Self::Jira {
        site_url,
        email,
        api_token,
        project_key,
        issue_type,
        resolve_transition_id,
      } => {
        let parsed = url::Url::parse(site_url).map_err(|e| ("siteUrl", format!("invalid URL: {e}")))?;
        if parsed.scheme() != "https" && !matches!(parsed.host_str(), Some("localhost" | "127.0.0.1")) {
          return Err(("siteUrl", "the URL must use https".to_owned()));
        }
        email
          .parse::<lettre::Address>()
          .map_err(|_| ("email", format!("{email} is not an email address")))?;
        given("apiToken", "API token", api_token, 500)?;
        let key_ok = project_key.len() <= 10
          && project_key.starts_with(|c: char| c.is_ascii_uppercase())
          && project_key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !key_ok {
          return Err((
            "projectKey",
            "a project key is capital letters and digits, like OPS".to_owned(),
          ));
        }
        given("issueType", "issue type", issue_type, 60)?;
        if resolve_transition_id
          .as_deref()
          .is_some_and(|id| id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()))
        {
          return Err(("resolveTransitionId", "a transition ID is a number".to_owned()));
        }
        Ok(())
      },
      _ => Ok(()),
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
    let tail = |secret: &str| ferricheck_core::text::suffix(secret, 4).to_owned();
    match self {
      Self::Email { to } => to.join(", "),
      Self::Slack { webhook_url } | Self::Discord { webhook_url } | Self::Teams { webhook_url } => {
        format!("{} webhook", host(webhook_url))
      },
      Self::Webhook { url, secret, .. } => {
        format!("{}{}", host(url), if secret.is_some() { ", signed" } else { "" })
      },
      Self::Pagerduty { routing_key, .. } => format!("routing key …{}", tail(routing_key)),
      Self::Jsm { api_key, .. } => format!("API integration …{}", tail(api_key)),
      Self::IncidentIo {
        alert_source_config_id, ..
      } => format!("alert source {alert_source_config_id}"),
      Self::Servicenow { instance_url, .. } => host(instance_url),
      Self::Jira {
        site_url, project_key, ..
      } => format!("{}, project {project_key}", host(site_url)),
    }
  }
}

/// The part of a stored configuration the browser may see. Webhook URLs
/// carry their credential in the path or query, so like keys, tokens and
/// signing secrets they are write-only once stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChannelSettings {
  Email {
    to: Vec<String>,
  },
  Slack {},
  Discord {},
  Teams {},
  #[serde(rename_all = "camelCase")]
  Webhook {
    signed: bool,
    /// While a rotation's overlap lasts, requests carry a signature with
    /// the previous secret too.
    #[serde(skip_serializing_if = "Option::is_none")]
    rotating_until: Option<DateTime<Utc>>,
  },
  /// `inbound`: it sends acknowledgements and resolutions back.
  Pagerduty {
    inbound: bool,
  },
  Jsm {
    inbound: bool,
  },
  #[serde(rename_all = "camelCase")]
  IncidentIo {
    alert_source_config_id: String,
    inbound: bool,
  },
  #[serde(rename_all = "camelCase")]
  Servicenow {
    instance_url: String,
    username: String,
  },
  #[serde(rename_all = "camelCase")]
  Jira {
    site_url: String,
    email: String,
    project_key: String,
    issue_type: String,
    resolve_transition_id: Option<String>,
  },
}

impl From<&ChannelConfig> for ChannelSettings {
  fn from(config: &ChannelConfig) -> Self {
    match config {
      ChannelConfig::Email { to } => Self::Email { to: to.clone() },
      ChannelConfig::Slack { .. } => Self::Slack {},
      ChannelConfig::Discord { .. } => Self::Discord {},
      ChannelConfig::Teams { .. } => Self::Teams {},
      ChannelConfig::Webhook {
        secret,
        previous_secret,
        previous_until,
        ..
      } => Self::Webhook {
        signed: secret.is_some(),
        rotating_until: previous_until.filter(|until| previous_secret.is_some() && *until > Utc::now()),
      },
      ChannelConfig::Pagerduty { inbound_secret, .. } => Self::Pagerduty {
        inbound: inbound_secret.is_some(),
      },
      ChannelConfig::Jsm { inbound_secret, .. } => Self::Jsm {
        inbound: inbound_secret.is_some(),
      },
      ChannelConfig::IncidentIo {
        alert_source_config_id,
        inbound_secret,
        ..
      } => Self::IncidentIo {
        alert_source_config_id: alert_source_config_id.clone(),
        inbound: inbound_secret.is_some(),
      },
      ChannelConfig::Servicenow {
        instance_url, username, ..
      } => Self::Servicenow {
        instance_url: instance_url.clone(),
        username: username.clone(),
      },
      ChannelConfig::Jira {
        site_url,
        email,
        project_key,
        issue_type,
        resolve_transition_id,
        ..
      } => Self::Jira {
        site_url: site_url.clone(),
        email: email.clone(),
        project_key: project_key.clone(),
        issue_type: issue_type.clone(),
        resolve_transition_id: resolve_transition_id.clone(),
      },
    }
  }
}

/// A webhook secret or other optional value in a patch: absent keeps it,
/// `null` removes it.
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

impl SecretPatch {
  fn apply(self, stored: Option<String>) -> Option<String> {
    match self {
      Self::Keep => stored,
      Self::Clear => None,
      Self::Set(value) => Some(value.trim().to_owned()).filter(|value| !value.is_empty()),
    }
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
    /// Omit to keep the stored one; `null` takes nothing back.
    #[serde(rename = "inboundSecret", default)]
    #[schema(value_type = Option<String>)]
    inbound_secret: SecretPatch,
  },
  Jsm {
    #[serde(rename = "apiKey", default)]
    api_key: Option<String>,
    /// Omit to keep the stored one; `null` takes nothing back.
    #[serde(rename = "inboundSecret", default)]
    #[schema(value_type = Option<String>)]
    inbound_secret: SecretPatch,
  },
  IncidentIo {
    #[serde(rename = "alertSourceConfigId", default)]
    alert_source_config_id: Option<String>,
    #[serde(default)]
    token: Option<String>,
    /// Omit to keep the stored one; `null` takes nothing back.
    #[serde(rename = "inboundSecret", default)]
    #[schema(value_type = Option<String>)]
    inbound_secret: SecretPatch,
  },
  Servicenow {
    #[serde(rename = "instanceUrl", default)]
    instance_url: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
  },
  Jira {
    #[serde(rename = "siteUrl", default)]
    site_url: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(rename = "apiToken", default)]
    api_token: Option<String>,
    #[serde(rename = "projectKey", default)]
    project_key: Option<String>,
    #[serde(rename = "issueType", default)]
    issue_type: Option<String>,
    /// Omit to keep; `null` stops transitioning issues on resolution.
    #[serde(rename = "resolveTransitionId", default)]
    #[schema(value_type = Option<String>)]
    resolve_transition_id: SecretPatch,
  },
}

impl ChannelPatch {
  /// The configuration after the patch, or the field it leaves without a
  /// value: a channel that changes kind has nothing stored to keep.
  pub fn apply(self, stored: ChannelConfig) -> Result<ChannelConfig, Refusal> {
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
        webhook_url: keep(
          "webhookUrl",
          "URL",
          webhook_url,
          stored_url(&stored, ChannelKind::Slack),
        )?,
      },
      Self::Discord { webhook_url } => ChannelConfig::Discord {
        webhook_url: keep(
          "webhookUrl",
          "URL",
          webhook_url,
          stored_url(&stored, ChannelKind::Discord),
        )?,
      },
      Self::Teams { webhook_url } => ChannelConfig::Teams {
        webhook_url: keep(
          "webhookUrl",
          "URL",
          webhook_url,
          stored_url(&stored, ChannelKind::Teams),
        )?,
      },
      Self::Webhook { url, secret } => {
        let (stored_url, stored_secret, previous_secret, previous_until) = match stored {
          ChannelConfig::Webhook {
            url,
            secret,
            previous_secret,
            previous_until,
          } => (Some(url), secret, previous_secret, previous_until),
          _ => (None, None, None, None),
        };
        // A secret set or removed by hand ends any rotation in progress.
        let rotation = matches!(secret, SecretPatch::Keep);
        ChannelConfig::Webhook {
          url: keep("url", "URL", url, stored_url)?,
          secret: secret.apply(stored_secret),
          previous_secret: previous_secret.filter(|_| rotation),
          previous_until: previous_until.filter(|_| rotation),
        }
      },
      Self::Pagerduty { .. } | Self::Jsm { .. } | Self::IncidentIo { .. } => self.apply_paging_tool(stored)?,
      Self::Servicenow { .. } | Self::Jira { .. } => self.apply_incident_tool(stored)?,
    })
  }

  fn apply_paging_tool(self, stored: ChannelConfig) -> Result<ChannelConfig, Refusal> {
    Ok(match self {
      Self::Pagerduty {
        routing_key,
        inbound_secret,
      } => {
        let (stored, stored_secret) = match stored {
          ChannelConfig::Pagerduty {
            routing_key,
            inbound_secret,
          } => (Some(routing_key), inbound_secret),
          _ => (None, None),
        };
        ChannelConfig::Pagerduty {
          routing_key: keep("routingKey", "routing key", routing_key, stored)?,
          inbound_secret: inbound_secret.apply(stored_secret),
        }
      },
      Self::Jsm {
        api_key,
        inbound_secret,
      } => {
        let (stored, stored_secret) = match stored {
          ChannelConfig::Jsm {
            api_key,
            inbound_secret,
          } => (Some(api_key), inbound_secret),
          _ => (None, None),
        };
        ChannelConfig::Jsm {
          api_key: keep("apiKey", "API key", api_key, stored)?,
          inbound_secret: inbound_secret.apply(stored_secret),
        }
      },
      Self::IncidentIo {
        alert_source_config_id,
        token,
        inbound_secret,
      } => {
        let (stored_id, stored_token, stored_secret) = match stored {
          ChannelConfig::IncidentIo {
            alert_source_config_id,
            token,
            inbound_secret,
          } => (Some(alert_source_config_id), Some(token), inbound_secret),
          _ => (None, None, None),
        };
        ChannelConfig::IncidentIo {
          inbound_secret: inbound_secret.apply(stored_secret),
          alert_source_config_id: keep(
            "alertSourceConfigId",
            "alert source ID",
            alert_source_config_id,
            stored_id,
          )?,
          token: keep("token", "alert source secret", token, stored_token)?,
        }
      },
      other => other.apply_incident_tool(stored)?,
    })
  }

  fn apply_incident_tool(self, stored: ChannelConfig) -> Result<ChannelConfig, Refusal> {
    Ok(match self {
      Self::Servicenow {
        instance_url,
        username,
        password,
      } => {
        let (stored_url, stored_user, stored_password) = match stored {
          ChannelConfig::Servicenow {
            instance_url,
            username,
            password,
          } => (Some(instance_url), Some(username), Some(password)),
          _ => (None, None, None),
        };
        ChannelConfig::Servicenow {
          instance_url: keep("instanceUrl", "instance URL", instance_url, stored_url)?,
          username: keep("username", "user name", username, stored_user)?,
          password: keep("password", "password", password, stored_password)?,
        }
      },
      Self::Jira {
        site_url,
        email,
        api_token,
        project_key,
        issue_type,
        resolve_transition_id,
      } => {
        let (stored_site, stored_email, stored_token, stored_key, stored_type, stored_transition) = match stored {
          ChannelConfig::Jira {
            site_url,
            email,
            api_token,
            project_key,
            issue_type,
            resolve_transition_id,
          } => (
            Some(site_url),
            Some(email),
            Some(api_token),
            Some(project_key),
            Some(issue_type),
            resolve_transition_id,
          ),
          _ => (None, None, None, None, None, None),
        };
        ChannelConfig::Jira {
          site_url: keep("siteUrl", "site URL", site_url, stored_site)?,
          email: keep("email", "email", email, stored_email)?,
          api_token: keep("apiToken", "API token", api_token, stored_token)?,
          project_key: keep("projectKey", "project key", project_key, stored_key)?,
          issue_type: keep(
            "issueType",
            "issue type",
            issue_type,
            stored_type.or_else(|| Some(task())),
          )?,
          resolve_transition_id: resolve_transition_id.apply(stored_transition),
        }
      },
      other => other.apply(stored)?,
    })
  }
}

/// A patched value: the one given, else the stored one, else a refusal
/// naming the field. A channel that changes kind has nothing stored to keep.
fn keep(field: &'static str, what: &str, given: Option<String>, stored: Option<String>) -> Result<String, Refusal> {
  given
    .map(|value| value.trim().to_owned())
    .filter(|value| !value.is_empty())
    .or(stored)
    .ok_or_else(|| (field, format!("enter the {what}")))
}

/// The events a webhook can subscribe to beyond the incidents its routes
/// send it. Incident events reach a subscribed webhook for every check, as
/// a route covering the whole organization would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub enum WebhookEvent {
  #[serde(rename = "incident.opened")]
  IncidentOpened,
  #[serde(rename = "incident.acknowledged")]
  IncidentAcknowledged,
  #[serde(rename = "incident.resolved")]
  IncidentResolved,
  #[serde(rename = "check.created")]
  CheckCreated,
  #[serde(rename = "check.updated")]
  CheckUpdated,
  #[serde(rename = "check.deleted")]
  CheckDeleted,
  /// A run that counted against its check failed.
  #[serde(rename = "run.failed")]
  RunFailed,
  /// The first passing run at a location after it failed.
  #[serde(rename = "run.recovered")]
  RunRecovered,
  #[serde(rename = "deploy.completed")]
  DeployCompleted,
  /// A browser session's browser started.
  #[serde(rename = "session.started")]
  SessionStarted,
  /// A browser session ended, with why.
  #[serde(rename = "session.ended")]
  SessionEnded,
  /// Every audit log entry: the audit stream.
  #[serde(rename = "audit.recorded")]
  AuditRecorded,
}

impl WebhookEvent {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::IncidentOpened => "incident.opened",
      Self::IncidentAcknowledged => "incident.acknowledged",
      Self::IncidentResolved => "incident.resolved",
      Self::CheckCreated => "check.created",
      Self::CheckUpdated => "check.updated",
      Self::CheckDeleted => "check.deleted",
      Self::RunFailed => "run.failed",
      Self::RunRecovered => "run.recovered",
      Self::DeployCompleted => "deploy.completed",
      Self::SessionStarted => "session.started",
      Self::SessionEnded => "session.ended",
      Self::AuditRecorded => "audit.recorded",
    }
  }
}

/// Everything an incident message says, assembled at delivery time.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
  /// `opened`, `escalated`, `reminder`, `acknowledged`, `resolved`, `test`,
  /// or, about a private location, `location.offline`,
  /// `location.recovered` and `runner.outdated`, about a tunnel,
  /// `tunnel.offline` and `tunnel.recovered`, about a suite,
  /// `suite.failed` and `suite.recovered`, or about the platform itself,
  /// `platform.degraded` and `platform.recovered`.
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
  /// The tunnel an alert about one names.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tunnel: Option<String>,
  /// The suite an alert about one of its runs names.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub suite: Option<String>,
  /// What an incident tool deduplicates on when there is no incident: an
  /// offline alert and the recovery that resolves it share one.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub dedup_key: Option<String>,
  /// Where whoever it reaches acknowledges or resolves the incident: a link
  /// acting as the person paged, or, in a room, one that asks for sign-in.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub respond_url: Option<String>,
}

/// Whether `event` signals recovery/resolution of an incident or alert.
#[must_use]
pub(crate) fn is_resolved_event(event: &str) -> bool {
  matches!(
    event,
    "resolved"
      | "location.recovered"
      | "tunnel.recovered"
      | "platform.recovered"
      | "suite.recovered"
      | "slo.burn_rate.resolved"
  )
}

impl Message {
  #[must_use]
  pub(crate) fn is_resolved(&self) -> bool {
    is_resolved_event(&self.event)
  }

  pub(crate) fn subject(&self) -> &str {
    self
      .check_name
      .as_deref()
      .or(self.location.as_deref())
      .or(self.tunnel.as_deref())
      .or(self.suite.as_deref())
      .unwrap_or(&self.title)
  }

  /// What a tool that groups alerts should group this one under: the
  /// incident, or for an alert about a location, that location.
  pub(crate) fn dedup_key(&self) -> String {
    self
      .dedup_key
      .clone()
      .or_else(|| self.incident_id.map(|id| id.to_string()))
      .unwrap_or_default()
  }

  pub(crate) fn headline(&self) -> String {
    let subject = self.subject();
    match self.event.as_str() {
      "location.offline" => format!("Location offline: {subject}"),
      "location.recovered" => format!("Location back online: {subject}"),
      "runner.outdated" => format!("Runner outdated: {subject}"),
      "tunnel.offline" => format!("Tunnel offline: {subject}"),
      "tunnel.recovered" => format!("Tunnel back online: {subject}"),
      "suite.failed" => format!("Suite failing: {subject}"),
      "suite.recovered" => format!("Suite passing again: {subject}"),
      "platform.degraded" => format!("ferricheck degraded: {subject}"),
      "platform.recovered" => format!("ferricheck recovered: {subject}"),
      "slo.burn_rate.firing" => format!("SLO burn rate alert: {subject}"),
      "slo.burn_rate.resolved" => format!("SLO burn rate recovered: {subject}"),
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
  pub(crate) fn context(&self) -> String {
    match &self.project {
      Some(project) => format!("{} / {project}", self.organization),
      None => self.organization.clone(),
    }
  }

  pub(crate) fn body(&self) -> String {
    let mut text = self.title.clone();
    if self.event != "test" && self.severity != "major" {
      let _ = write!(text, "\nSeverity: {}", self.severity);
    }
    if let Some(cause) = &self.cause {
      let _ = write!(text, "\nLikely cause: {cause}");
    } else if let Some(error) = &self.error {
      let _ = write!(text, "\n{error}");
    }
    if let (Some(minutes), Some(_)) = (self.minutes_down(), self.incident_id) {
      let _ = write!(text, "\nDown for {minutes} min");
    }
    text
  }

  pub(crate) fn minutes_down(&self) -> Option<i64> {
    self
      .resolved_at
      .map(|resolved| (resolved - self.opened_at).num_minutes())
  }

  pub(crate) fn color(&self) -> &'static str {
    if self.is_resolved() {
      return "#16a34a";
    }
    match self.event.as_str() {
      "acknowledged" | "runner.outdated" => "#ca8a04",
      "test" => "#2563eb",
      _ => "#dc2626",
    }
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn a_summary_shows_the_last_four_characters_of_any_key() {
    let jsm = ChannelConfig::Jsm {
      api_key: "clé-東京".into(),
      inbound_secret: None,
    };
    assert!(jsm.validate().is_ok());
    assert_eq!(jsm.summary(), "API integration …é-東京");
  }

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
        routing_key: "short".into(),
        inbound_secret: None,
      }
      .validate()
      .is_err()
    );
    let jira = |key: &str| ChannelConfig::Jira {
      site_url: "https://acme.atlassian.net".into(),
      email: "salama@example.com".into(),
      api_token: "t0k3n".into(),
      project_key: key.into(),
      issue_type: "Task".into(),
      resolve_transition_id: None,
    };
    assert!(jira("OPS").validate().is_ok());
    assert_eq!(jira("ops").validate().unwrap_err().0, "projectKey");
    assert_eq!(
      ChannelConfig::IncidentIo {
        alert_source_config_id: "01H/../x".into(),
        token: "s".into(),
        inbound_secret: None,
      }
      .validate()
      .unwrap_err()
      .0,
      "alertSourceConfigId"
    );
  }

  #[test]
  fn summaries_hide_secrets() {
    let webhook = ChannelConfig::Webhook {
      url: "https://example.com/hook?token=abc".into(),
      secret: Some("s".into()),
      previous_secret: None,
      previous_until: None,
    };
    assert_eq!(webhook.summary(), "example.com, signed");
    let pd = ChannelConfig::Pagerduty {
      routing_key: "a".repeat(28) + "wxyz",
      inbound_secret: Some("pagerduty signing secret".into()),
    };
    assert_eq!(pd.summary(), "routing key …wxyz");
    let servicenow = ChannelConfig::Servicenow {
      instance_url: "https://acme.service-now.com".into(),
      username: "ferricheck".into(),
      password: "hunter2".into(),
    };
    assert_eq!(servicenow.summary(), "acme.service-now.com");
    assert_eq!(
      ChannelSettings::from(&servicenow),
      ChannelSettings::Servicenow {
        instance_url: "https://acme.service-now.com".into(),
        username: "ferricheck".into()
      },
      "the password never leaves the server"
    );
  }

  #[test]
  fn patches_keep_credentials_they_leave_out() {
    let stored = ChannelConfig::Webhook {
      url: "https://example.com/hook?token=abc".into(),
      secret: Some("s3cret".into()),
      previous_secret: None,
      previous_until: None,
    };
    assert_eq!(
      ChannelSettings::from(&stored),
      ChannelSettings::Webhook {
        signed: true,
        rotating_until: None
      },
      "the browser learns a secret is set, not what it is"
    );
    let patch = |json: serde_json::Value| serde_json::from_value::<ChannelPatch>(json).unwrap();

    let kept = patch(json!({ "kind": "webhook" })).apply(stored.clone()).unwrap();
    assert!(
      matches!(&kept, ChannelConfig::Webhook { url, secret: Some(s), .. } if url.ends_with("token=abc") && s == "s3cret")
    );
    let unsigned = patch(json!({ "kind": "webhook", "secret": null }))
      .apply(stored.clone())
      .unwrap();
    assert!(matches!(unsigned, ChannelConfig::Webhook { secret: None, .. }));
    let moved = patch(json!({ "kind": "webhook", "url": "https://example.com/v2" }))
      .apply(stored.clone())
      .unwrap();
    assert!(
      matches!(&moved, ChannelConfig::Webhook { url, secret: Some(_), .. } if url == "https://example.com/v2"),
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

    let jira = ChannelConfig::Jira {
      site_url: "https://acme.atlassian.net".into(),
      email: "salama@example.com".into(),
      api_token: "t0k3n".into(),
      project_key: "OPS".into(),
      issue_type: "Bug".into(),
      resolve_transition_id: Some("31".into()),
    };
    let renamed = patch(json!({ "kind": "jira", "projectKey": "SRE" }))
      .apply(jira.clone())
      .unwrap();
    assert!(matches!(
      &renamed,
      ChannelConfig::Jira { api_token, project_key, resolve_transition_id: Some(t), .. }
        if api_token == "t0k3n" && project_key == "SRE" && t == "31"
    ));
    let untransitioned = patch(json!({ "kind": "jira", "resolveTransitionId": null }))
      .apply(jira)
      .unwrap();
    assert!(matches!(
      untransitioned,
      ChannelConfig::Jira {
        resolve_transition_id: None,
        ..
      }
    ));
  }

  #[test]
  fn a_new_secret_ends_a_rotation() {
    let rotating = ChannelConfig::Webhook {
      url: "https://example.com/hook".into(),
      secret: Some("whsec_new".into()),
      previous_secret: Some("whsec_old".into()),
      previous_until: Some(Utc::now() + chrono::Duration::hours(1)),
    };
    assert!(matches!(
      ChannelSettings::from(&rotating),
      ChannelSettings::Webhook {
        rotating_until: Some(_),
        ..
      }
    ));
    let patch = |json: serde_json::Value| serde_json::from_value::<ChannelPatch>(json).unwrap();
    assert!(matches!(
      patch(json!({ "kind": "webhook" })).apply(rotating.clone()).unwrap(),
      ChannelConfig::Webhook {
        previous_secret: Some(_),
        ..
      }
    ));
    assert!(matches!(
      patch(json!({ "kind": "webhook", "secret": "typed" }))
        .apply(rotating)
        .unwrap(),
      ChannelConfig::Webhook {
        previous_secret: None,
        previous_until: None,
        ..
      }
    ));
  }
}
