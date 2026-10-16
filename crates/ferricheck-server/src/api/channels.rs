use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::{Cursor, Page, non_empty};
use crate::auth::{ClientIp, OrgAccess};
use crate::error::{ApiError, ApiResult};
use crate::notify::channels::{ChannelConfig, Message};
use crate::notify::send_checked;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
    .routes(routes!(test))
    .routes(routes!(list_routes, create_route))
    .routes(routes!(delete_route))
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
  let name = non_empty("name", &input.name, 80)?;
  input.config.validate().map_err(ApiError::Unprocessable)?;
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

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ChannelUpdate {
  pub name: Option<String>,
  /// Replaces the stored configuration; omit to keep it.
  pub config: Option<ChannelConfig>,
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
    .map(|name| non_empty("name", name, 80))
    .transpose()?;
  let (sealed, summary, kind) = match &input.config {
    Some(config) => {
      config.validate().map_err(ApiError::Unprocessable)?;
      (
        Some(state.crypto.seal_json(config)?),
        Some(config.summary()),
        Some(config.kind().as_str()),
      )
    },
    None => (None, None, None),
  };
  let mut tx = state.db.begin().await?;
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
    incident_id: Uuid::nil(),
    title: "This is a test alert. If you can read it, the channel works.".to_owned(),
    check_name: "Example check".to_owned(),
    check_id: Uuid::nil(),
    project: "Default".to_owned(),
    organization: row.org_name,
    error: None,
    cause: None,
    opened_at: Utc::now(),
    resolved_at: None,
    url: state.config.link(&format!("/{slug}/settings/alerts")),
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
  pub channel_id: Uuid,
  /// Neither set: every check in the organization.
  pub project_id: Option<Uuid>,
  pub check_id: Option<Uuid>,
  /// Any of `opened`, `acknowledged`, `resolved`.
  pub events: Vec<String>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Route>)))]
async fn list_routes(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Route>>> {
  let routes = sqlx::query_as!(
    Route,
    "SELECT id, channel_id, project_id, check_id, events FROM alert_routes WHERE org_id = $1 ORDER BY id",
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(routes))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RouteInput {
  pub channel_id: Uuid,
  pub project_id: Option<Uuid>,
  pub check_id: Option<Uuid>,
  pub events: Option<Vec<String>>,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path)),
  request_body = RouteInput, responses((status = 201, body = Route)))]
async fn create_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<RouteInput>,
) -> ApiResult<(StatusCode, Json<Route>)> {
  access.write()?;
  if input.project_id.is_some() && input.check_id.is_some() {
    return Err(ApiError::Unprocessable(
      "route a project or a check, not both".to_owned(),
    ));
  }
  let events = input
    .events
    .unwrap_or_else(|| vec!["opened".to_owned(), "resolved".to_owned()]);
  if events.is_empty()
    || events
      .iter()
      .any(|e| !matches!(e.as_str(), "opened" | "acknowledged" | "resolved"))
  {
    return Err(ApiError::Unprocessable(
      "events are opened, acknowledged and resolved".to_owned(),
    ));
  }
  // Every referenced row must belong to this organization.
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM alert_channels WHERE id = $1 AND org_id = $4)
          AND ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM projects WHERE id = $2 AND org_id = $4))
          AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM checks WHERE id = $3 AND org_id = $4)) AS "ok!""#,
    input.channel_id,
    input.project_id,
    input.check_id,
    access.org_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::Unprocessable("unknown channel, project or check".to_owned()));
  }
  let route = sqlx::query_as!(
    Route,
    "INSERT INTO alert_routes (org_id, channel_id, project_id, check_id, events) VALUES ($1, $2, $3, $4, $5)
     RETURNING id, channel_id, project_id, check_id, events",
    access.org_id,
    input.channel_id,
    input.project_id,
    input.check_id,
    &events,
  )
  .fetch_one(&state.db)
  .await?;
  Ok((StatusCode::CREATED, Json(route)))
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
    "SELECT n.id, n.channel_id, c.name AS channel_name, n.incident_id, n.event, n.status, n.attempts, n.last_error,
            n.created_at, n.sent_at
     FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
     WHERE n.org_id = $1 AND n.id < $2 ORDER BY n.id DESC LIMIT $3",
    access.org_id,
    cursor.before(),
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}
