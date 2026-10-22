use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{Role, Severity};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::checks::normalize_tags;
use crate::api::types::{Cursor, Page, required};
use crate::auth::{ClientIp, OrgAccess};
use crate::error::{ApiError, ApiResult};
use crate::notify::channels::{ChannelConfig, ChannelPatch, ChannelSettings, Message};
use crate::notify::send_checked;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_channel, update, delete))
    .routes(routes!(test))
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
  pub created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/channels", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Channel>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Channel>>> {
  let channels = sqlx::query_as!(
    Channel,
    "SELECT id, kind, name, summary, enabled, created_at FROM alert_channels WHERE org_id = $1 ORDER BY name",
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
}

const fn yes() -> bool {
  true
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/channels", tag = "alerting", params(("org" = String, Path)),
  request_body = ChannelInput, responses((status = 201, body = Channel)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Json(input): Json<ChannelInput>,
) -> ApiResult<(StatusCode, Json<Channel>)> {
  access.require(Role::Admin)?;
  let name = required("name", &input.name, 80)?;
  validate(&input.config)?;
  let sealed = state.crypto.seal_json(&input.config)?;
  let mut tx = state.db.begin().await?;
  let channel = sqlx::query_as!(
    Channel,
    "INSERT INTO alert_channels (org_id, kind, name, config, summary, enabled) VALUES ($1, $2, $3, $4, $5, $6)
     RETURNING id, kind, name, summary, enabled, created_at",
    access.org_id,
    input.config.kind().as_str(),
    name,
    sealed,
    input.config.summary(),
    input.enabled,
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
    ip,
    "channel.created",
    channel.id,
    json!({ "name": channel.name, "kind": channel.kind }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(channel)))
}

fn validate(config: &ChannelConfig) -> ApiResult<()> {
  config
    .validate()
    .map_err(|message| ApiError::invalid(format!("config.{}", config.field()), message))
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
  access.require(Role::Admin)?;
  let row = sqlx::query!(
    "SELECT id, kind, name, summary, enabled, created_at, config FROM alert_channels WHERE id = $1 AND org_id = $2",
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
  pub enabled: Option<bool>,
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/channels/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ChannelUpdate, responses((status = 200, body = Channel)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<ChannelUpdate>,
) -> ApiResult<Json<Channel>> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let name = input
    .name
    .as_deref()
    .map(|name| required("name", name, 80))
    .transpose()?;
  let mut tx = state.db.begin().await?;
  let (sealed, summary, kind) = match input.config {
    Some(change) => {
      let stored = sqlx::query_scalar!(
        "SELECT config FROM alert_channels WHERE id = $1 AND org_id = $2 FOR UPDATE",
        id,
        access.org_id
      )
      .fetch_optional(&mut *tx)
      .await?
      .ok_or(ApiError::NotFound("channel"))?;
      let config = change
        .apply(state.crypto.open_json(&stored)?)
        .map_err(|(field, message)| ApiError::invalid(format!("config.{field}"), message))?;
      validate(&config)?;
      (
        Some(state.crypto.seal_json(&config)?),
        Some(config.summary()),
        Some(config.kind().as_str()),
      )
    },
    None => (None, None, None),
  };
  let channel = sqlx::query_as!(
    Channel,
    "UPDATE alert_channels SET name = coalesce($3, name), config = coalesce($4, config), summary = coalesce($5, summary),
            kind = coalesce($6, kind), enabled = coalesce($7, enabled)
     WHERE id = $1 AND org_id = $2 RETURNING id, kind, name, summary, enabled, created_at",
    id,
    access.org_id,
    name,
    sealed,
    summary,
    kind,
    input.enabled,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  audit::record(
    &mut *tx,
    &access,
    ip,
    "channel.updated",
    id,
    json!({ "name": channel.name }),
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
  ip: ClientIp,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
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
  audit::record(&mut *tx, &access, ip, "channel.deleted", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Sends a sample alert now and reports what the channel answered.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/channels/{id}/test", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 503, description = "Delivery failed")))]
async fn test(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (slug, id) = path;
  access.require(Role::Admin)?;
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
  send_checked(&state, &config, &message)
    .await
    .map_err(|error| ApiError::Unavailable(format!("the channel did not accept the message: {error:#}")))?;
  Ok(StatusCode::NO_CONTENT)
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
  access.write()?;
  let valid = check_route(&state, access.org_id, &input).await?;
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
  .fetch_one(&state.db)
  .await?;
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
  access.write()?;
  let valid = check_route(&state, access.org_id, &input).await?;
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
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("route"))?;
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
  access.write()?;
  sqlx::query!(
    "DELETE FROM alert_routes WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
  pub id: Uuid,
  pub channel_id: Uuid,
  pub channel_name: String,
  pub incident_id: Option<Uuid>,
  pub event: String,
  pub status: String,
  pub attempts: i16,
  pub last_error: Option<String>,
  pub created_at: DateTime<Utc>,
  pub sent_at: Option<DateTime<Utc>>,
}

/// The delivery log: what was sent where, and what failed.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/notifications", tag = "alerting", params(("org" = String, Path), Cursor),
  responses((status = 200, body = Page<Delivery>)))]
async fn deliveries(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<Delivery>>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Delivery,
    r#"SELECT n.id, n.channel_id AS "channel_id!", c.name AS channel_name, n.incident_id, n.event, n.status, n.attempts, n.last_error,
            n.created_at, n.sent_at
     FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
     WHERE n.org_id = $1 AND n.id < $2 ORDER BY n.id DESC LIMIT $3"#,
    access.org_id,
    cursor.before(),
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}
