use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Severity;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::alert_routes::{self, Uses, may_list};
use crate::api::audit;
use crate::api::types::{Cursor, Page, required};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::notify::channels::{ChannelConfig, ChannelPatch, ChannelSettings, Message, WebhookEvent};
use crate::notify::deliver::{Envelope, Payload, new_secret};
use crate::notify::send_checked;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_channel, update, delete))
    .routes(routes!(restore))
    .routes(routes!(test))
    .routes(routes!(rotate_secret))
    .routes(routes!(replay))
    .routes(routes!(deliveries))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
  pub id: Uuid,
  pub kind: String,
  pub name: String,
  /// The non-secret description, e.g. the webhook's host.
  pub summary: String,
  pub enabled: bool,
  /// Events a webhook receives beyond its routes' incidents.
  pub events: Vec<String>,
  /// Why ferricheck switched the channel off itself.
  pub disabled_reason: Option<String>,
  pub created_at: DateTime<Utc>,
  /// When it was deleted; it can be restored until it is purged 30 days on.
  pub deleted_at: Option<DateTime<Utc>>,
  pub can: Vec<OrgAction>,
}

struct ChannelRow {
  id: Uuid,
  kind: String,
  name: String,
  summary: String,
  enabled: bool,
  events: Vec<String>,
  disabled_reason: Option<String>,
  created_at: DateTime<Utc>,
  deleted_at: Option<DateTime<Utc>>,
}

impl ChannelRow {
  fn into_channel(self, access: &OrgAccess) -> Channel {
    Channel {
      id: self.id,
      kind: self.kind,
      name: self.name,
      summary: self.summary,
      enabled: self.enabled,
      events: self.events,
      disabled_reason: self.disabled_reason,
      created_at: self.created_at,
      deleted_at: self.deleted_at,
      can: [OrgAction::ChannelsEdit]
        .into_iter()
        .filter(|action| access.require(*action).is_ok())
        .collect(),
    }
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChannelFilter {
  /// The deleted channels that can still be restored, instead of the rest.
  #[serde(default)]
  pub deleted: bool,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/channels", tag = "alerting", params(("org" = String, Path), ChannelFilter),
  responses((status = 200, body = Vec<Channel>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<ChannelFilter>,
) -> ApiResult<Json<Vec<Channel>>> {
  may_list(&access)?;
  let channels = sqlx::query_as!(
    ChannelRow,
    "SELECT id, kind, name, summary, enabled, events, disabled_reason, created_at, deleted_at
     FROM alert_channels WHERE org_id = $1 AND (deleted_at IS NOT NULL) = $2 ORDER BY lower(name), id",
    access.org_id,
    filter.deleted,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(
    channels.into_iter().map(|row| row.into_channel(&access)).collect(),
  ))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelInput {
  pub name: String,
  pub config: ChannelConfig,
  #[serde(default = "yes")]
  pub enabled: bool,
  /// Route every check in the organization here on creation.
  #[serde(default)]
  pub route_all: bool,
  /// For a webhook: the events it subscribes to.
  #[serde(default)]
  pub events: Vec<WebhookEvent>,
}

const fn yes() -> bool {
  true
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/channels", tag = "alerting", params(("org" = String, Path)),
  request_body = ChannelInput, responses((status = 201, body = Channel)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ChannelInput>,
) -> ApiResult<(StatusCode, Json<Channel>)> {
  access.require(OrgAction::ChannelsEdit)?;
  let name = required("name", &input.name, 80)?;
  let mut config = input.config;
  if let ChannelConfig::Webhook {
    previous_secret,
    previous_until,
    ..
  } = &mut config
  {
    // A rotation only starts from the rotate endpoint.
    *previous_secret = None;
    *previous_until = None;
  }
  validate(&config)?;
  let events = subscriptions(&config, &input.events)?;
  let sealed = state.crypto.seal_json(&config)?;
  let mut tx = state.db.begin().await?;
  let channel = sqlx::query_as!(
    ChannelRow,
    "INSERT INTO alert_channels (org_id, kind, name, config, summary, enabled, events)
     VALUES ($1, $2, $3, $4, $5, $6, $7)
     RETURNING id, kind, name, summary, enabled, events, disabled_reason, created_at, deleted_at",
    access.org_id,
    config.kind().as_str(),
    name,
    sealed,
    config.summary(),
    input.enabled,
    &events,
  )
  .fetch_one(&mut *tx)
  .await?;
  if input.route_all {
    sqlx::query!(
      "INSERT INTO alert_routes (org_id, channel_id) VALUES ($1, $2)",
      access.org_id,
      channel.id
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "channel.created",
    channel.id,
    json!({ "name": channel.name, "kind": channel.kind, "summary": channel.summary, "events": channel.events }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    "alerting.updated",
    json!({ "channelId": channel.id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(channel.into_channel(&access))))
}

fn validate(config: &ChannelConfig) -> ApiResult<()> {
  config
    .validate()
    .map_err(|(field, message)| ApiError::invalid(format!("config.{field}"), message))
}

/// The events a channel may subscribe to: only webhooks take any.
fn subscriptions(config: &ChannelConfig, events: &[WebhookEvent]) -> ApiResult<Vec<String>> {
  if !events.is_empty() && !matches!(config, ChannelConfig::Webhook { .. }) {
    return Err(ApiError::invalid("events", "only webhooks subscribe to events"));
  }
  let mut names: Vec<String> = events.iter().map(|event| event.as_str().to_owned()).collect();
  names.sort_unstable();
  names.dedup();
  Ok(names)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDetail {
  #[serde(flatten)]
  pub channel: Channel,
  /// The configuration without its credentials.
  pub settings: ChannelSettings,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/channels/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = ChannelDetail)))]
async fn get_channel(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<ChannelDetail>> {
  let (_, id) = path;
  access.require(OrgAction::AlertsRead)?;
  let row = sqlx::query!(
    "SELECT id, kind, name, summary, enabled, events, disabled_reason, created_at, deleted_at, config
     FROM alert_channels WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state.crypto.open_json(&row.config)?;
  Ok(Json(ChannelDetail {
    channel: ChannelRow {
      id: row.id,
      kind: row.kind,
      name: row.name,
      summary: row.summary,
      enabled: row.enabled,
      events: row.events,
      disabled_reason: row.disabled_reason,
      created_at: row.created_at,
      deleted_at: row.deleted_at,
    }
    .into_channel(&access),
    settings: ChannelSettings::from(&config),
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ChannelUpdate {
  pub name: Option<String>,
  /// The new configuration; credentials left out keep their stored value.
  /// Omit to keep the configuration as it is.
  pub config: Option<ChannelPatch>,
  /// Turning a channel back on clears why it was switched off.
  pub enabled: Option<bool>,
  /// For a webhook: the events it subscribes to, replacing the list.
  pub events: Option<Vec<WebhookEvent>>,
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/channels/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ChannelUpdate, responses((status = 200, body = Channel)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<ChannelUpdate>,
) -> ApiResult<Json<Channel>> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let name = input
    .name
    .as_deref()
    .map(|name| required("name", name, 80))
    .transpose()?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, kind, summary, enabled, events, config FROM alert_channels
     WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let stored: ChannelConfig = state.crypto.open_json(&before.config)?;
  let config = match input.config {
    Some(change) => {
      let config = change
        .apply(stored)
        .map_err(|(field, message)| ApiError::invalid(format!("config.{field}"), message))?;
      validate(&config)?;
      config
    },
    None => stored,
  };
  let events = match &input.events {
    Some(events) => subscriptions(&config, events)?,
    None if matches!(config, ChannelConfig::Webhook { .. }) => before.events.clone(),
    None => Vec::new(),
  };
  let channel = sqlx::query_as!(
    ChannelRow,
    "UPDATE alert_channels SET name = coalesce($3, name), config = $4, summary = $5, kind = $6,
            enabled = coalesce($7, enabled), events = $8,
            disabled_reason = CASE WHEN $7 THEN NULL ELSE disabled_reason END
     WHERE id = $1 AND org_id = $2
     RETURNING id, kind, name, summary, enabled, events, disabled_reason, created_at, deleted_at",
    id,
    access.org_id,
    name,
    state.crypto.seal_json(&config)?,
    config.summary(),
    config.kind().as_str(),
    input.enabled,
    &events,
  )
  .fetch_one(&mut *tx)
  .await?;
  // Credentials never reach the log: the summary stands in for them.
  let changes = audit::diff(
    &json!({ "name": before.name, "kind": before.kind, "summary": before.summary, "enabled": before.enabled,
             "events": before.events }),
    &json!({ "name": channel.name, "kind": channel.kind, "summary": channel.summary, "enabled": channel.enabled,
             "events": channel.events }),
  );
  audit::record(
    &mut *tx,
    &access,
    "channel.updated",
    id,
    json!({ "name": channel.name, "changes": changes }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    "alerting.updated",
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(channel.into_channel(&access)))
}

/// Refused while a route, an escalation step, the location alerts or an
/// open incident it was paged for uses the channel, naming them. Otherwise
/// the channel is deleted softly: out of every list and sending nothing,
/// its deliveries kept, restorable for 30 days.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/channels/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "SELECT name FROM alert_channels WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let mut uses = Vec::new();
  let routes = alert_routes::using(&mut tx, access.org_id, Uses::Channel(id)).await?;
  if !routes.is_empty() {
    uses.push(alert_routes::listed(&routes));
  }
  let other = sqlx::query!(
    r#"SELECT
         coalesce((SELECT array_agg(DISTINCT p.name ORDER BY p.name) FROM escalation_targets t
                   JOIN escalation_policies p ON p.id = t.policy_id WHERE t.channel_id = $1), '{}') AS "policies!",
         EXISTS (SELECT 1 FROM org_observability o WHERE o.org_id = $2 AND $1 = ANY(o.platform_alert_channel_ids))
           AS "locations!",
         (SELECT count(DISTINCT e.incident_id) FROM escalation_recipients r
          JOIN escalation_runs e ON e.id = r.run_id WHERE r.channel_id = $1) AS "incidents!""#,
    id,
    access.org_id,
  )
  .fetch_one(&mut *tx)
  .await?;
  match other.policies.as_slice() {
    [] => {},
    [one] => uses.push(format!("the escalation policy {one}")),
    many => uses.push(format!("the escalation policies {}", many.join(", "))),
  }
  if other.locations {
    uses.push("the location alerts".to_owned());
  }
  match other.incidents {
    0 => {},
    1 => uses.push("an open incident it was paged for".to_owned()),
    n => uses.push(format!("{n} open incidents it was paged for")),
  }
  if !uses.is_empty() {
    let listed = match uses.split_last() {
      Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
      _ => uses.concat(),
    };
    return Err(ApiError::Conflict(format!(
      "{name} is used by {listed}; send them elsewhere first"
    )));
  }
  sqlx::query!(
    "UPDATE alert_channels SET deleted_at = now(), deleted_by = $2 WHERE id = $1",
    id,
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE notifications SET status = 'failed', last_error = 'the channel was deleted'
     WHERE channel_id = $1 AND status = 'pending'",
    id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "channel.deleted", id, json!({ "name": name })).await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    "alerting.updated",
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Brings back a channel deleted in the last 30 days, switched off until
/// someone turns it on.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/channels/{id}/restore", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Channel), (status = 409)))]
async fn restore(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Channel>> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let mut tx = state.db.begin().await?;
  let channel = sqlx::query_as!(
    ChannelRow,
    "UPDATE alert_channels SET deleted_at = NULL, deleted_by = NULL, enabled = false
     WHERE id = $1 AND org_id = $2 AND deleted_at IS NOT NULL
     RETURNING id, kind, name, summary, enabled, events, disabled_reason, created_at, deleted_at",
    id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  audit::record(
    &mut *tx,
    &access,
    "channel.restored",
    id,
    json!({ "name": channel.name }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    "alerting.updated",
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(channel.into_channel(&access)))
}

/// Sends a sample alert now and reports what the channel answered. The
/// attempt is kept in the delivery log like any other.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/channels/{id}/test", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 503, description = "Delivery failed")))]
async fn test(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (slug, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let row = sqlx::query!(
    "SELECT c.config, o.name AS org_name FROM alert_channels c JOIN organizations o ON o.id = c.org_id
     WHERE c.id = $1 AND c.org_id = $2 AND c.deleted_at IS NULL",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state.crypto.open_json(&row.config)?;
  let message = Message {
    event: "test".to_owned(),
    incident_id: Some(Uuid::nil()),
    title: "This is a test alert. If you can read it, the channel works.".to_owned(),
    severity: Severity::Major.as_str().to_owned(),
    check_name: Some("Example check".to_owned()),
    check_id: None,
    project: None,
    organization: row.org_name,
    error: None,
    cause: None,
    opened_at: Utc::now(),
    resolved_at: None,
    url: state.config.link(&format!("/{slug}/alerts/channels")),
    location: None,
    tunnel: None,
    dedup_key: None,
  };
  let record = serde_json::to_value(&message).map_err(anyhow::Error::from)?;
  let envelope = Envelope {
    id: Uuid::now_v7(),
    payload: Payload::Incident(Box::new(message)),
    link: None,
  };
  let outcome = send_checked(&state, &config, &envelope).await;
  let (receipt, error) = match outcome {
    Ok(receipt) => (receipt, None),
    Err(failure) => (failure.receipt, Some(failure.message)),
  };
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "INSERT INTO notifications (id, org_id, channel_id, event, payload, status, attempts, last_error, sent_at,
                                attempted_at, response_status, latency_ms, response_excerpt)
     VALUES ($1, $2, $3, 'test', $4, $5, 1, $6, CASE WHEN $6::text IS NULL THEN now() END, now(), $7, $8, $9)",
    envelope.id,
    access.org_id,
    id,
    record,
    if error.is_none() { "sent" } else { "failed" },
    error,
    receipt.status.and_then(|s| i16::try_from(s).ok()),
    receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
    receipt.excerpt,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "channel.tested",
    id,
    json!({ "delivered": error.is_none() }),
  )
  .await?;
  tx.commit().await?;
  match error {
    None => Ok(StatusCode::NO_CONTENT),
    Some(error) => Err(ApiError::Unavailable(format!(
      "the channel did not accept the message: {error}"
    ))),
  }
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rotation {
  /// How long the previous secret keeps signing beside the new one; a day
  /// unless given, at most a week.
  pub overlap_minutes: Option<u32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RotatedSecret {
  /// The new signing secret, shown this once.
  pub secret: String,
  /// Until when requests also carry a signature with the previous secret.
  pub previous_valid_until: Option<DateTime<Utc>>,
}

/// Replaces a webhook's signing secret with a new Standard Webhooks one.
/// Until the overlap ends, every request carries a signature with each, so
/// receivers can switch over without dropping a delivery.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/channels/{id}/rotate-secret", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = Rotation, responses((status = 200, body = RotatedSecret)))]
async fn rotate_secret(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  body: Option<Json<Rotation>>,
) -> ApiResult<Json<RotatedSecret>> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let overlap = body.and_then(|Json(body)| body.overlap_minutes).unwrap_or(24 * 60);
  if overlap > 7 * 24 * 60 {
    return Err(ApiError::invalid("overlapMinutes", "at most a week"));
  }
  let mut tx = state.db.begin().await?;
  let stored = sqlx::query_scalar!(
    "SELECT config FROM alert_channels WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let ChannelConfig::Webhook { url, secret, .. } = state.crypto.open_json(&stored)? else {
    return Err(ApiError::Unprocessable(
      "only webhooks have a signing secret".to_owned(),
    ));
  };
  let fresh = new_secret();
  let until = (secret.is_some() && overlap > 0).then(|| Utc::now() + chrono::Duration::minutes(i64::from(overlap)));
  let config = ChannelConfig::Webhook {
    url,
    previous_secret: secret.filter(|_| until.is_some()),
    previous_until: until,
    secret: Some(fresh.clone()),
  };
  sqlx::query!(
    "UPDATE alert_channels SET config = $2, summary = $3 WHERE id = $1",
    id,
    state.crypto.seal_json(&config)?,
    config.summary(),
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "channel.secret_rotated",
    id,
    json!({ "overlapMinutes": overlap }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    "alerting.updated",
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(RotatedSecret {
    secret: fresh,
    previous_valid_until: until,
  }))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
  pub id: Uuid,
  pub channel_id: Uuid,
  pub channel_name: String,
  pub incident_id: Option<Uuid>,
  /// An incident event (`opened`, `resolved`, ...), `test`, or a webhook
  /// event type (`check.updated`, `audit.recorded`, ...).
  pub event: String,
  /// `pending`, `sent` or `failed`.
  pub status: String,
  pub attempts: i16,
  pub last_error: Option<String>,
  /// The HTTP status of the latest attempt.
  pub response_status: Option<i16>,
  pub latency_ms: Option<i32>,
  /// The start of the latest response body.
  pub response_excerpt: Option<String>,
  pub attempted_at: Option<DateTime<Utc>>,
  /// The delivery this one replays; both carry the same `webhook-id`.
  pub replay_of: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub sent_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct DeliveryFilter {
  /// Only this channel's deliveries.
  pub channel: Option<Uuid>,
  /// `pending`, `sent` or `failed`.
  pub status: Option<String>,
}

/// The delivery log: what was sent where, what the far end answered, and
/// what failed.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/notifications", tag = "alerting",
  params(("org" = String, Path), Cursor, DeliveryFilter), responses((status = 200, body = Page<Delivery>)))]
async fn deliveries(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<DeliveryFilter>,
) -> ApiResult<Json<Page<Delivery>>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Delivery,
    r#"SELECT n.id, n.channel_id AS "channel_id!", c.name AS channel_name, n.incident_id, n.event, n.status, n.attempts, n.last_error,
            n.response_status, n.latency_ms, n.response_excerpt, n.attempted_at, n.replay_of, n.created_at, n.sent_at
     FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
     WHERE n.org_id = $1 AND n.id < $2 AND ($4::uuid IS NULL OR n.channel_id = $4)
       AND ($5::text IS NULL OR n.status = $5)
       AND ($6::uuid[] IS NULL OR (n.incident_id IS NULL AND $7) OR EXISTS (
         SELECT 1 FROM incidents i WHERE i.id = n.incident_id AND i.project_id = ANY($6)))
     ORDER BY n.id DESC LIMIT $3"#,
    access.org_id,
    cursor.before(),
    limit + 1,
    filter.channel,
    filter.status,
    access.reachable(),
    access.org_wide(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

/// Sends a delivery again, as a new entry in the log under the same
/// `webhook-id`, so a receiver that deduplicates sees one message.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/notifications/{id}/replay", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 201, body = Delivery)))]
async fn replay(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<(StatusCode, Json<Delivery>)> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let mut tx = state.db.begin().await?;
  let original = sqlx::query!(
    "SELECT n.channel_id, n.event, c.enabled, c.deleted_at IS NOT NULL AS \"deleted!\"
     FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
     WHERE n.id = $1 AND n.org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("delivery"))?;
  if original.event == "test" {
    return Err(ApiError::Unprocessable("send a new test instead".to_owned()));
  }
  if original.deleted {
    return Err(ApiError::Conflict(
      "the channel was deleted; restore it first".to_owned(),
    ));
  }
  if !original.enabled {
    return Err(ApiError::Conflict("turn the channel on first".to_owned()));
  }
  let delivery = sqlx::query_as!(
    Delivery,
    r#"WITH copy AS (
         INSERT INTO notifications (org_id, channel_id, incident_id, event, payload, replay_of)
         SELECT org_id, channel_id, incident_id, event, payload, coalesce(replay_of, id)
         FROM notifications WHERE id = $1
         RETURNING *
       )
       SELECT n.id AS "id!", n.channel_id AS "channel_id!", c.name AS channel_name, n.incident_id, n.event AS "event!",
              n.status AS "status!", n.attempts AS "attempts!", n.last_error, n.response_status, n.latency_ms,
              n.response_excerpt, n.attempted_at, n.replay_of, n.created_at AS "created_at!", n.sent_at
       FROM copy n JOIN alert_channels c ON c.id = n.channel_id"#,
    id,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "notification.replayed",
    id,
    json!({ "channelId": original.channel_id, "event": original.event, "replay": delivery.id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(delivery)))
}
