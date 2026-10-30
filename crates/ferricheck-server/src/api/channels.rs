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
use crate::api::audit;
use crate::api::checks::normalize_tags;
use crate::api::types::{Cursor, Page, required};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::notify::channels::{ChannelConfig, ChannelPatch, ChannelSettings, Message, WebhookEvent};
use crate::notify::deliver::{Envelope, Payload, new_secret};
use crate::notify::send_checked;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_channel, update, delete))
    .routes(routes!(test))
    .routes(routes!(rotate_secret))
    .routes(routes!(replay))
    .routes(routes!(list_routes, create_route))
    .routes(routes!(update_route, delete_route))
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
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/channels", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Channel>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Channel>>> {
  let channels = sqlx::query_as!(
    Channel,
    "SELECT id, kind, name, summary, enabled, events, disabled_reason, created_at
     FROM alert_channels WHERE org_id = $1 ORDER BY name",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(channels))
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
    Channel,
    "INSERT INTO alert_channels (org_id, kind, name, config, summary, enabled, events)
     VALUES ($1, $2, $3, $4, $5, $6, $7)
     RETURNING id, kind, name, summary, enabled, events, disabled_reason, created_at",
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
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(channel)))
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
  access.require(OrgAction::ChannelsEdit)?;
  let row = sqlx::query!(
    "SELECT id, kind, name, summary, enabled, events, disabled_reason, created_at, config
     FROM alert_channels WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state.crypto.open_json(&row.config)?;
  Ok(Json(ChannelDetail {
    channel: Channel {
      id: row.id,
      kind: row.kind,
      name: row.name,
      summary: row.summary,
      enabled: row.enabled,
      events: row.events,
      disabled_reason: row.disabled_reason,
      created_at: row.created_at,
    },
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
    "SELECT name, kind, summary, enabled, events, config FROM alert_channels WHERE id = $1 AND org_id = $2 FOR UPDATE",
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
    Channel,
    "UPDATE alert_channels SET name = coalesce($3, name), config = $4, summary = $5, kind = $6,
            enabled = coalesce($7, enabled), events = $8,
            disabled_reason = CASE WHEN $7 THEN NULL ELSE disabled_reason END
     WHERE id = $1 AND org_id = $2
     RETURNING id, kind, name, summary, enabled, events, disabled_reason, created_at",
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
  tx.commit().await?;
  Ok(Json(channel))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/channels/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM alert_channels WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("channel"));
  }
  sqlx::query!(
    r#"UPDATE escalation_steps s SET channel_ids = array_remove(s.channel_ids, $1)
       FROM escalation_policies p WHERE p.id = s.policy_id AND p.org_id = $2 AND $1 = ANY(s.channel_ids)"#,
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "channel.deleted", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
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
     WHERE c.id = $1 AND c.org_id = $2",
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
    project: Some("Default".to_owned()),
    organization: row.org_name,
    error: None,
    cause: None,
    opened_at: Utc::now(),
    resolved_at: None,
    url: state.config.link(&format!("/{slug}/settings/alerts")),
    location: None,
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
    "SELECT config FROM alert_channels WHERE id = $1 AND org_id = $2 FOR UPDATE",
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
  tx.commit().await?;
  Ok(Json(RotatedSecret {
    secret: fresh,
    previous_valid_until: until,
  }))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Route {
  pub id: Uuid,
  /// Exactly one of channel and policy is set.
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  /// At most one of project, check and tags is set; none covers every
  /// check in the organization.
  pub project_id: Option<Uuid>,
  pub check_id: Option<Uuid>,
  /// Checks carrying any of these tags.
  pub tags: Vec<String>,
  /// Any of `opened`, `acknowledged`, `resolved`.
  pub events: Vec<String>,
  /// Repeats the alert this often while the incident stays open and
  /// unacknowledged.
  pub remind_minutes: Option<i32>,
}

fn route_data(route: &Route) -> serde_json::Value {
  json!({ "channelId": route.channel_id, "policyId": route.policy_id, "projectId": route.project_id,
          "checkId": route.check_id, "tags": route.tags, "events": route.events, "remindMinutes": route.remind_minutes })
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Route>)))]
async fn list_routes(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Route>>> {
  let routes = sqlx::query_as!(
    Route,
    "SELECT id, channel_id, policy_id, project_id, check_id, tags, events, remind_minutes
     FROM alert_routes WHERE org_id = $1 ORDER BY id",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(routes))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RouteInput {
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  pub project_id: Option<Uuid>,
  pub check_id: Option<Uuid>,
  #[serde(default)]
  pub tags: Vec<String>,
  pub events: Option<Vec<String>>,
  pub remind_minutes: Option<u32>,
}

/// A route as stored, once it names only rows that belong to the organization.
struct ValidRoute {
  tags: Vec<String>,
  events: Vec<String>,
  remind_minutes: Option<i32>,
}

async fn check_route(state: &AppState, org: Uuid, input: &RouteInput) -> ApiResult<ValidRoute> {
  if input.channel_id.is_some() == input.policy_id.is_some() {
    return Err(ApiError::invalid(
      "channelId",
      "send to a channel or to an escalation policy",
    ));
  }
  let tags = normalize_tags(&input.tags)?;
  let scopes =
    usize::from(input.project_id.is_some()) + usize::from(input.check_id.is_some()) + usize::from(!tags.is_empty());
  if scopes > 1 {
    return Err(ApiError::Unprocessable(
      "route a project, a check or tags, one at a time".to_owned(),
    ));
  }
  let events = input
    .events
    .clone()
    .unwrap_or_else(|| vec!["opened".to_owned(), "resolved".to_owned()]);
  if events.is_empty()
    || events
      .iter()
      .any(|e| !matches!(e.as_str(), "opened" | "acknowledged" | "resolved"))
  {
    return Err(ApiError::invalid(
      "events",
      "events are opened, acknowledged and resolved",
    ));
  }
  let opened = events.iter().any(|e| e == "opened");
  if input.policy_id.is_some() && !opened {
    return Err(ApiError::invalid(
      "events",
      "an escalation policy starts when an incident opens",
    ));
  }
  let remind_minutes = match input.remind_minutes {
    Some(minutes) if !(5..=1440).contains(&minutes) => {
      return Err(ApiError::invalid("remindMinutes", "between 5 and 1440 minutes"));
    },
    Some(_) if !opened => {
      return Err(ApiError::invalid(
        "remindMinutes",
        "reminders repeat the opened alert, so the route must send it",
      ));
    },
    minutes => minutes.and_then(|m| i32::try_from(m).ok()),
  };
  let owned = sqlx::query_scalar!(
    r#"SELECT ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM alert_channels WHERE id = $1 AND org_id = $5))
          AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM escalation_policies WHERE id = $2 AND org_id = $5))
          AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM projects WHERE id = $3 AND org_id = $5))
          AND ($4::uuid IS NULL OR EXISTS (SELECT 1 FROM checks WHERE id = $4 AND org_id = $5)) AS "ok!""#,
    input.channel_id,
    input.policy_id,
    input.project_id,
    input.check_id,
    org,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::Unprocessable(
      "unknown channel, escalation policy, project or check".to_owned(),
    ));
  }
  Ok(ValidRoute {
    tags,
    events,
    remind_minutes,
  })
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path)),
  request_body = RouteInput, responses((status = 201, body = Route)))]
async fn create_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<RouteInput>,
) -> ApiResult<(StatusCode, Json<Route>)> {
  access.require(OrgAction::AlertsEdit)?;
  let valid = check_route(&state, access.org_id, &input).await?;
  let mut tx = state.db.begin().await?;
  let route = sqlx::query_as!(
    Route,
    "INSERT INTO alert_routes (org_id, channel_id, policy_id, project_id, check_id, tags, events, remind_minutes)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
     RETURNING id, channel_id, policy_id, project_id, check_id, tags, events, remind_minutes",
    access.org_id,
    input.channel_id,
    input.policy_id,
    input.project_id,
    input.check_id,
    &valid.tags,
    &valid.events,
    valid.remind_minutes,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "alert_route.created", route.id, route_data(&route)).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(route)))
}

/// Replaces where a route sends and what it covers. Open incidents keep the
/// escalation they started with until they are acknowledged or resolved.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RouteInput, responses((status = 200, body = Route)))]
async fn update_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<RouteInput>,
) -> ApiResult<Json<Route>> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let valid = check_route(&state, access.org_id, &input).await?;
  let mut tx = state.db.begin().await?;
  let route = sqlx::query_as!(
    Route,
    "UPDATE alert_routes SET channel_id = $3, policy_id = $4, project_id = $5, check_id = $6, tags = $7, events = $8,
            remind_minutes = $9
     WHERE id = $1 AND org_id = $2
     RETURNING id, channel_id, policy_id, project_id, check_id, tags, events, remind_minutes",
    id,
    access.org_id,
    input.channel_id,
    input.policy_id,
    input.project_id,
    input.check_id,
    &valid.tags,
    &valid.events,
    valid.remind_minutes,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("route"))?;
  audit::record(&mut *tx, &access, "alert_route.updated", route.id, route_data(&route)).await?;
  tx.commit().await?;
  Ok(Json(route))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM alert_routes WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() > 0 {
    audit::record(&mut *tx, &access, "alert_route.deleted", id, json!({})).await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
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
         SELECT 1 FROM incidents i LEFT JOIN checks ch ON ch.id = i.check_id
         WHERE i.id = n.incident_id AND (ch.project_id = ANY($6) OR (i.check_id IS NULL AND $7))))
     ORDER BY n.id DESC LIMIT $3"#,
    access.org_id,
    cursor.before(),
    limit + 1,
    filter.channel,
    filter.status,
    access.visible(),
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
    "SELECT n.channel_id, n.event, c.enabled FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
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
