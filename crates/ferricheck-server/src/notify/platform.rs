//! Alerts about an organization's own infrastructure rather than its
//! checks: a location with no runner online, a runner older than the
//! control plane, a tunnel with no agent. They travel the same outbox as
//! incident alerts, to the channels the organization picked for them, or by
//! email to its owners and admins when it picked none.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::notify::channels::{ChannelConfig, Message};
use crate::state::AppState;

pub const OFFLINE: &str = "location.offline";
pub const RECOVERED: &str = "location.recovered";
pub const OUTDATED: &str = "runner.outdated";
pub const TUNNEL_OFFLINE: &str = "tunnel.offline";
pub const TUNNEL_RECOVERED: &str = "tunnel.recovered";
pub const CHANNEL_FAILING: &str = "channel.failing";

/// What a platform alert is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
  Location {
    id: Uuid,
    name: String,
  },
  Tunnel {
    id: Uuid,
    name: String,
    /// The slug of the tunnel's project, for the link.
    project: String,
    project_name: String,
  },
  /// A channel whose deliveries started failing.
  Channel {
    id: Uuid,
    name: String,
  },
}

/// What an outbox row for a platform alert carries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformAlert {
  pub subject: Subject,
  pub title: String,
  /// `major` for a location without runners or a tunnel without agents,
  /// `minor` for an old runner.
  pub severity: String,
  /// Ties an offline alert to the recovery that resolves it.
  pub dedup_key: String,
}

/// Queues `event` for the organization's platform alert channels, or for
/// its admins when it has none.
pub async fn enqueue(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  event: &str,
  alert: &PlatformAlert,
) -> anyhow::Result<()> {
  let payload = serde_json::to_value(alert)?;
  let channels = sqlx::query_scalar!(
    r#"SELECT ch.id FROM org_observability ob
       JOIN alert_channels ch ON ch.id = ANY(ob.platform_alert_channel_ids) AND ch.org_id = ob.org_id AND ch.enabled AND ch.deleted_at IS NULL
       WHERE ob.org_id = $1"#,
    org,
  )
  .fetch_all(&mut **tx)
  .await?;
  if channels.is_empty() {
    sqlx::query!(
      "INSERT INTO notifications (org_id, event, payload) VALUES ($1, $2, $3)",
      org,
      event,
      payload,
    )
    .execute(&mut **tx)
    .await?;
  } else {
    sqlx::query!(
      "INSERT INTO notifications (org_id, channel_id, event, payload)
       SELECT $1, channel, $2, $3 FROM unnest($4::uuid[]) AS channel",
      org,
      event,
      payload,
      &channels,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

/// Tells the organization's owners and admins by email that a channel's
/// deliveries started failing: never through a channel, which may be the
/// one failing.
pub async fn channel_failing(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  channel: Uuid,
  error: &str,
) -> anyhow::Result<()> {
  let name = sqlx::query_scalar!("SELECT name FROM alert_channels WHERE id = $1", channel)
    .fetch_one(&mut **tx)
    .await?;
  let alert = PlatformAlert {
    title: format!("{name} is failing: {error}"),
    subject: Subject::Channel { id: channel, name },
    severity: "major".to_owned(),
    dedup_key: format!("channel:{channel}"),
  };
  sqlx::query!(
    "INSERT INTO notifications (org_id, event, payload) VALUES ($1, $2, $3)",
    org,
    CHANNEL_FAILING,
    serde_json::to_value(&alert)?,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// The message a channel shows for a queued platform alert.
pub async fn message(
  state: &AppState,
  org: Uuid,
  event: &str,
  created_at: DateTime<Utc>,
  payload: serde_json::Value,
) -> anyhow::Result<Message> {
  let alert: PlatformAlert = serde_json::from_value(payload)?;
  let organization = sqlx::query!("SELECT name, slug FROM organizations WHERE id = $1", org)
    .fetch_one(&state.db)
    .await?;
  let url = page(&organization.slug, &alert.subject);
  let (project, location, tunnel) = match alert.subject {
    Subject::Location { name, .. } => (None, Some(name), None),
    Subject::Tunnel { name, project_name, .. } => (Some(project_name), None, Some(name)),
    Subject::Channel { .. } => (None, None, None),
  };
  Ok(Message {
    event: event.to_owned(),
    incident_id: None,
    title: alert.title,
    severity: alert.severity,
    check_name: None,
    check_id: None,
    project,
    organization: organization.name,
    error: None,
    cause: None,
    opened_at: created_at,
    resolved_at: matches!(event, RECOVERED | TUNNEL_RECOVERED).then(Utc::now),
    url: state.config.link(&url),
    location,
    tunnel,
    dedup_key: Some(alert.dedup_key),
  })
}

/// The web page of what an alert is about: a location under the
/// organization's Locations, a tunnel under its project's Tunnels.
fn page(org: &str, subject: &Subject) -> String {
  match subject {
    Subject::Location { id, .. } => format!("/{org}/locations/{id}"),
    Subject::Tunnel { id, project, .. } => format!("/{org}/{project}/tunnels/{id}"),
    Subject::Channel { id, .. } => format!("/{org}/alerts/channels/{id}"),
  }
}

/// Email to the organization's owners and admins, for an alert no channel
/// was picked for.
pub async fn admins(state: &AppState, org: Uuid) -> anyhow::Result<ChannelConfig> {
  let to = sqlx::query_scalar!(
    r#"SELECT u.email::text AS "email!" FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND m.role IN ('owner', 'admin') ORDER BY m.created_at LIMIT 20"#,
    org,
  )
  .fetch_all(&state.db)
  .await?;
  if to.is_empty() {
    anyhow::bail!("the organization has no owner or admin to tell");
  }
  Ok(ChannelConfig::Email { to })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn links_open_the_section_pages() {
    let id = Uuid::nil();
    let location = Subject::Location {
      id,
      name: "Office".to_owned(),
    };
    assert_eq!(page("acme", &location), format!("/acme/locations/{id}"));
    let tunnel = Subject::Tunnel {
      id,
      name: "office".to_owned(),
      project: "web".to_owned(),
      project_name: "Web".to_owned(),
    };
    assert_eq!(page("acme", &tunnel), format!("/acme/web/tunnels/{id}"));
  }
}
