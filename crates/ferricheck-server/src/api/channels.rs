use axum::extract::State;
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
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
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
  pub health: Health,
  /// The latest attempt to deliver anything here.
  pub last_delivery: Option<LastDelivery>,
  pub used_by: UsedBy,
  pub created_at: DateTime<Utc>,
  /// When it was deleted; it can be restored until it is purged 30 days on.
  pub deleted_at: Option<DateTime<Utc>>,
  pub can: Vec<OrgAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
  /// The latest delivery that finished arrived.
  Healthy,
  /// A delivery gave up and none has arrived since.
  Failing,
  /// Nothing was sent here yet.
  Untested,
  /// Switched off, or deleted.
  Off,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Health {
  pub status: HealthStatus,
  /// Since when it has been failing.
  pub since: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LastDelivery {
  pub at: DateTime<Utc>,
  /// As the delivery log says it: `delivered`, `retrying`, `failed` or `not_sent`.
  pub status: String,
  pub response_status: Option<i16>,
  pub error: Option<String>,
}

/// What would stop the channel being deleted.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsedBy {
  pub routes: i64,
  pub policies: i64,
  /// Open incidents it was paged for, which it must hear the end of.
  pub open_incidents: i64,
  /// Suites it tells when they fail and recover.
  pub suites: i64,
}

/// The organization's channels, or the one named, with their health, use
/// and latest delivery.
pub(crate) async fn load(
  state: &AppState,
  access: &OrgAccess,
  id: Option<Uuid>,
  deleted: bool,
) -> ApiResult<Vec<Channel>> {
  let rows = sqlx::query!(
    r#"SELECT c.id, c.kind, c.name, c.summary, c.enabled, c.events, c.disabled_reason, c.created_at, c.deleted_at,
              c.failing_since,
              (SELECT count(*) FROM alert_routes r WHERE r.channel_id = c.id) AS "routes!",
              (SELECT count(DISTINCT t.policy_id) FROM escalation_targets t WHERE t.channel_id = c.id) AS "policies!",
              (SELECT count(DISTINCT e.incident_id) FROM escalation_recipients x
               JOIN escalation_runs e ON e.id = x.run_id WHERE x.channel_id = c.id) AS "open_incidents!",
              (SELECT count(*) FROM suite_channels s WHERE s.channel_id = c.id) AS "suites!",
              l.attempted_at AS "last_at?", l.status AS "last_status?", l.response_status AS "last_code?",
              l.last_error AS "last_error?",
              EXISTS (SELECT 1 FROM notifications n WHERE n.channel_id = c.id AND n.status <> 'pending')
                AS "finished!"
       FROM alert_channels c
       LEFT JOIN LATERAL (
         SELECT n.attempted_at, n.response_status, n.last_error,
                CASE WHEN n.status = 'pending' THEN 'retrying' WHEN n.status = 'sent' THEN 'delivered'
                     ELSE n.status END AS status
         FROM notifications n WHERE n.channel_id = c.id AND n.attempted_at IS NOT NULL
         ORDER BY n.id DESC LIMIT 1) l ON true
       WHERE c.org_id = $1 AND ($2::uuid IS NULL OR c.id = $2) AND ($2::uuid IS NOT NULL OR (c.deleted_at IS NOT NULL) = $3)
       ORDER BY lower(c.name), c.id"#,
    access.org_id,
    id,
    deleted,
  )
  .fetch_all(&state.db)
  .await?;
  let can: Vec<OrgAction> = [OrgAction::ChannelsEdit]
    .into_iter()
    .filter(|action| access.require(*action).is_ok())
    .collect();
  Ok(
    rows
      .into_iter()
      .map(|row| {
        let status = if !row.enabled || row.deleted_at.is_some() {
          HealthStatus::Off
        } else if row.failing_since.is_some() {
          HealthStatus::Failing
        } else if row.finished {
          HealthStatus::Healthy
        } else {
          HealthStatus::Untested
        };
        Channel {
          id: row.id,
          kind: row.kind,
          name: row.name,
          summary: row.summary,
          enabled: row.enabled,
          events: row.events,
          disabled_reason: row.disabled_reason,
          health: Health {
            status,
            since: row.failing_since.filter(|_| status == HealthStatus::Failing),
          },
          last_delivery: row.last_at.map(|at| LastDelivery {
            at,
            status: row.last_status.unwrap_or_default(),
            response_status: row.last_code,
            error: row.last_error,
          }),
          used_by: UsedBy {
            routes: row.routes,
            policies: row.policies,
            open_incidents: row.open_incidents,
            suites: row.suites,
          },
          created_at: row.created_at,
          deleted_at: row.deleted_at,
          can: can.clone(),
        }
      })
      .collect(),
  )
}

/// A channel as a write returned it, before its health and use are read.
struct ChannelRow {
  id: Uuid,
  kind: String,
  name: String,
  summary: String,
  enabled: bool,
  events: Vec<String>,
}

async fn load_one(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Channel> {
  load(state, access, Some(id), false)
    .await?
    .pop()
    .ok_or(ApiError::NotFound("channel"))
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChannelFilter {
  /// The deleted channels that can still be restored, instead of the rest.
  #[serde(default)]
  pub deleted: bool,
}

/// List alert channels.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/channels", tag = "alerting", params(("org" = String, Path), ChannelFilter),
  responses((status = 200, body = Page<Channel>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<ChannelFilter>,
) -> ApiResult<Json<Page<Channel>>> {
  may_list(&access)?;
  Ok(Json(Page::all(load(&state, &access, None, filter.deleted).await?)))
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

/// Create an alert channel.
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
  let sealed = state
    .keys
    .seal_json(access.org_id, crate::crypto::Purpose::Channel, &config)
    .await?;
  let mut tx = state.db.begin().await?;
  let channel = sqlx::query_as!(
    ChannelRow,
    "INSERT INTO alert_channels (org_id, kind, name, config, summary, enabled, events)
     VALUES ($1, $2, $3, $4, $5, $6, $7)
     RETURNING id, kind, name, summary, enabled, events",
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
    EventKind::AlertingUpdated,
    json!({ "channelId": channel.id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(load_one(&state, &access, channel.id).await?)))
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
  /// The last 7 days of deliveries here.
  pub stats: ChannelStats,
  /// Everything that sends here.
  pub uses: ChannelUses,
  /// For an incident tool: where it sends back what happens there.
  pub inbound: Option<Inbound>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Inbound {
  /// The address to give the tool's webhook.
  pub url: String,
  /// Whether a signing secret is set, without which nothing is taken back.
  pub configured: bool,
  /// When it last sent something that verified.
  pub received_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelStats {
  pub delivered: i64,
  pub failed: i64,
  pub not_sent: i64,
  pub p95_latency_ms: Option<i32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelUses {
  pub routes: Vec<UsingRoute>,
  pub policies: Vec<UsingPolicy>,
  pub open_incidents: Vec<UsingIncident>,
  pub suites: Vec<UsingSuite>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsingSuite {
  pub id: Uuid,
  pub name: String,
  pub project_slug: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsingRoute {
  pub id: Uuid,
  /// Null for the organization's.
  pub project_slug: Option<String>,
  /// What it covers, as a sentence: "every incident in Web".
  pub covers: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsingPolicy {
  pub id: Uuid,
  pub name: String,
  /// The steps, counted from 1, that page the channel.
  pub steps: Vec<i32>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsingIncident {
  pub id: Uuid,
  pub title: String,
  pub project_slug: String,
}

async fn uses(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<ChannelUses> {
  let mut tx = state.db.begin().await?;
  let described = alert_routes::using_routes(&mut tx, access.org_id, Uses::Channel(id)).await?;
  let policies = sqlx::query!(
    r#"SELECT p.id, p.name, array_agg(DISTINCT t.position + 1 ORDER BY t.position + 1) AS "steps!: Vec<i32>"
       FROM escalation_targets t JOIN escalation_policies p ON p.id = t.policy_id
       WHERE t.channel_id = $1 GROUP BY p.id, p.name ORDER BY lower(p.name)"#,
    id
  )
  .fetch_all(&mut *tx)
  .await?;
  let incidents = sqlx::query!(
    r#"SELECT DISTINCT i.id, i.title, p.slug
       FROM escalation_recipients x JOIN escalation_runs e ON e.id = x.run_id
       JOIN incidents i ON i.id = e.incident_id JOIN projects p ON p.id = i.project_id
       WHERE x.channel_id = $1 AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))
       ORDER BY i.id DESC"#,
    id,
    access.reachable(),
  )
  .fetch_all(&mut *tx)
  .await?;
  let suites = sqlx::query_as!(
    UsingSuite,
    r#"SELECT s.id, s.name, p.slug AS project_slug
       FROM suite_channels c JOIN suites s ON s.id = c.suite_id JOIN projects p ON p.id = s.project_id
       WHERE c.channel_id = $1 AND ($2::uuid[] IS NULL OR s.project_id = ANY($2))
       ORDER BY lower(s.name)"#,
    id,
    access.reachable(),
  )
  .fetch_all(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok(ChannelUses {
    suites,
    routes: described
      .into_iter()
      .map(|route| UsingRoute {
        id: route.id,
        project_slug: route.project_slug,
        covers: route.covers,
      })
      .collect(),
    policies: policies
      .into_iter()
      .map(|row| UsingPolicy {
        id: row.id,
        name: row.name,
        steps: row.steps,
      })
      .collect(),
    open_incidents: incidents
      .into_iter()
      .map(|row| UsingIncident {
        id: row.id,
        title: row.title,
        project_slug: row.slug,
      })
      .collect(),
  })
}

/// Get an alert channel.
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
    "SELECT id, config, inbound_at FROM alert_channels WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state
    .keys
    .open_json(access.org_id, crate::crypto::Purpose::Channel, &row.config)
    .await?;
  let inbound = matches!(
    config,
    ChannelConfig::Pagerduty { .. } | ChannelConfig::Jsm { .. } | ChannelConfig::IncidentIo { .. }
  )
  .then(|| Inbound {
    url: state.config.link(&format!("/api/v1/inbound/{id}")),
    configured: config.inbound_secret().is_some(),
    received_at: row.inbound_at,
  });
  let week = sqlx::query_as!(
    ChannelStats,
    r#"SELECT count(*) FILTER (WHERE status = 'sent') AS "delivered!",
              count(*) FILTER (WHERE status = 'failed') AS "failed!",
              count(*) FILTER (WHERE status = 'not_sent') AS "not_sent!",
              (percentile_disc(0.95) WITHIN GROUP (ORDER BY latency_ms) FILTER (WHERE status = 'sent'))::int
                AS p95_latency_ms
       FROM notifications WHERE channel_id = $1 AND created_at > now() - interval '7 days'"#,
    id
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(ChannelDetail {
    channel: load_one(&state, &access, row.id).await?,
    stats: week,
    uses: uses(&state, &access, id).await?,
    settings: ChannelSettings::from(&config),
    inbound,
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

/// Update an alert channel.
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
  let stored: ChannelConfig = state
    .keys
    .open_json(access.org_id, crate::crypto::Purpose::Channel, &before.config)
    .await?;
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
     RETURNING id, kind, name, summary, enabled, events",
    id,
    access.org_id,
    name,
    state
      .keys
      .seal_json(access.org_id, crate::crypto::Purpose::Channel, &config)
      .await?,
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
    EventKind::AlertingUpdated,
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load_one(&state, &access, channel.id).await?))
}

/// Delete an alert channel.
///
/// Refused while a route, an escalation step, a suite or an open incident
/// it was paged for uses the channel, naming them. Otherwise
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
         (SELECT count(DISTINCT e.incident_id) FROM escalation_recipients r
          JOIN escalation_runs e ON e.id = r.run_id WHERE r.channel_id = $1) AS "incidents!",
         coalesce((SELECT array_agg(s.name ORDER BY s.name) FROM suite_channels c
                   JOIN suites s ON s.id = c.suite_id WHERE c.channel_id = $1), '{}') AS "suites!""#,
    id,
  )
  .fetch_one(&mut *tx)
  .await?;
  match other.policies.as_slice() {
    [] => {},
    [one] => uses.push(format!("the escalation policy {one}")),
    many => uses.push(format!("the escalation policies {}", many.join(", "))),
  }
  match other.suites.as_slice() {
    [] => {},
    [one] => uses.push(format!("the suite {one}")),
    many => uses.push(format!("the suites {}", many.join(", "))),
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
    EventKind::AlertingUpdated,
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Restore an alert channel.
///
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
     RETURNING id, kind, name, summary, enabled, events",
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
    EventKind::AlertingUpdated,
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load_one(&state, &access, channel.id).await?))
}

/// Send a test alert.
///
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
  // The delivery's id comes from the database, as every other delivery's
  // does, so the log orders it among them on one clock.
  let row = sqlx::query!(
    r#"SELECT c.config, o.name AS org_name, uuidv7() AS "delivery!"
       FROM alert_channels c JOIN organizations o ON o.id = c.org_id
       WHERE c.id = $1 AND c.org_id = $2 AND c.deleted_at IS NULL"#,
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state
    .keys
    .open_json(access.org_id, crate::crypto::Purpose::Channel, &row.config)
    .await?;
  if matches!(config, ChannelConfig::Email { .. }) {
    crate::api::orgs::require_verified_email(&state, &access).await?;
  }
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
    suite: None,
    dedup_key: None,
    respond_url: None,
  };
  let record = serde_json::to_value(&message).map_err(anyhow::Error::from)?;
  let envelope = Envelope {
    id: row.delivery,
    payload: Payload::Incident(Box::new(message)),
    link: None,
  };
  let outcome = send_checked(&state, &config, &envelope).await;
  let (receipt, error) = match outcome {
    Ok(receipt) => (receipt, None),
    Err(failure) => (failure.receipt, Some(failure.message)),
  };
  record_test(&state, &access, id, envelope.id, &record, &receipt, error.as_deref()).await?;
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

/// Rotate a webhook's signing secret.
///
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
  let ChannelConfig::Webhook { url, secret, .. } = state
    .keys
    .open_json(access.org_id, crate::crypto::Purpose::Channel, &stored)
    .await?
  else {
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
    state
      .keys
      .seal_json(access.org_id, crate::crypto::Purpose::Channel, &config)
      .await?,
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
    EventKind::AlertingUpdated,
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(RotatedSecret {
    secret: fresh,
    previous_valid_until: until,
  }))
}

/// Keeps a test in the delivery log like any other delivery: it starts or
/// ends the channel's failing streak, without telling admins who are
/// looking at it.
async fn record_test(
  state: &AppState,
  access: &OrgAccess,
  id: Uuid,
  delivery: Uuid,
  record: &serde_json::Value,
  receipt: &crate::notify::deliver::Receipt,
  error: Option<&str>,
) -> ApiResult<()> {
  let status = match (error, receipt.skipped) {
    (Some(_), _) => "failed",
    (None, true) => "not_sent",
    (None, false) => "sent",
  };
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "INSERT INTO notifications (id, org_id, channel_id, event, payload, request, status, attempts, last_error, sent_at,
                                attempted_at, response_status, latency_ms, response_excerpt)
     VALUES ($1, $2, $3, 'test', $4, $4, $5, 1, $6, CASE WHEN $6::text IS NULL THEN now() END, now(), $7, $8, $9)",
    delivery,
    access.org_id,
    id,
    record,
    status,
    error,
    receipt.status.and_then(|s| i16::try_from(s).ok()),
    receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
    receipt.excerpt,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO notification_attempts (notification_id, attempt, response_status, latency_ms, response_excerpt, error)
     VALUES ($1, 1, $2, $3, $4, $5)",
    delivery,
    receipt.status.and_then(|s| i16::try_from(s).ok()),
    receipt.latency_ms.and_then(|ms| i32::try_from(ms).ok()),
    receipt.excerpt,
    error,
  )
  .execute(&mut *tx)
  .await?;
  if status != "not_sent" {
    sqlx::query!(
      "UPDATE alert_channels SET failing_since = CASE WHEN $2 THEN coalesce(failing_since, now()) END WHERE id = $1",
      id,
      error.is_some(),
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    access,
    "channel.tested",
    id,
    json!({ "delivered": error.is_none() }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "channelId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}
