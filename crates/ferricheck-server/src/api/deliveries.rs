//! The delivery log: every message ferricheck sent a channel or the
//! organization's admins, what the far end answered on each attempt, and a
//! replay. An organization list holds the projects the caller reaches, as
//! the other organization sections do; a project's holds its incidents' and
//! its tunnels' deliveries.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::{Cursor, Page};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_deliveries))
    .routes(routes!(list_project_deliveries))
    .routes(routes!(get_delivery))
    .routes(routes!(replay_delivery))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
  pub id: Uuid,
  /// Null for an alert emailed to the organization's owners and admins.
  pub channel_id: Option<Uuid>,
  /// The channel's name, or "Owners and admins".
  pub destination: String,
  /// `incident`, `infrastructure`, `suite`, `test` or `event`.
  pub kind: String,
  /// An incident event (`opened`, `escalated`, ...), `test`, an
  /// infrastructure alert (`location.offline`, ...) or a webhook event type.
  pub event: String,
  /// `queued`, `retrying`, `delivered`, `failed` or `not_sent`.
  pub status: String,
  pub attempts: i16,
  pub last_error: Option<String>,
  /// The HTTP status of the latest attempt.
  pub response_status: Option<i16>,
  pub latency_ms: Option<i32>,
  /// The start of the latest response body, or why nothing was sent.
  pub response_excerpt: Option<String>,
  pub attempted_at: Option<DateTime<Utc>>,
  pub incident_id: Option<Uuid>,
  pub incident_title: Option<String>,
  pub project_slug: Option<String>,
  /// The delivery this one replays; both carry the same `webhook-id`.
  pub replay_of: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub sent_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct DeliveryFilter {
  /// Any of `queued`, `retrying`, `delivered`, `failed`, `not_sent`.
  #[serde(default)]
  pub status: Vec<String>,
  /// Any of `incident`, `infrastructure`, `suite`, `test`, `event`.
  #[serde(default)]
  pub kind: Vec<String>,
  /// Only this channel's.
  pub channel: Option<Uuid>,
  /// Only this incident's.
  pub incident: Option<Uuid>,
  /// Only these projects', by slug (organization list).
  #[serde(default)]
  pub project: Vec<String>,
  pub since: Option<DateTime<Utc>>,
  pub until: Option<DateTime<Utc>>,
}

const STATUSES: &[&str] = &["queued", "retrying", "delivered", "failed", "not_sent"];
const KINDS: &[&str] = &["incident", "infrastructure", "suite", "test", "event"];

fn check(filter: &DeliveryFilter) -> ApiResult<()> {
  if let Some(bad) = filter.status.iter().find(|s| !STATUSES.contains(&s.as_str())) {
    return Err(ApiError::invalid("status", format!("{bad} is not a delivery status")));
  }
  if let Some(bad) = filter.kind.iter().find(|k| !KINDS.contains(&k.as_str())) {
    return Err(ApiError::invalid("kind", format!("{bad} is not a kind of delivery")));
  }
  Ok(())
}

fn some<T>(values: &[T]) -> Option<&[T]> {
  (!values.is_empty()).then_some(values)
}

/// One page of deliveries. `projects` limits incident and tunnel
/// deliveries to those projects; `org_wide` admits those about no project.
pub(crate) async fn page(
  state: &AppState,
  org: Uuid,
  cursor: &Cursor,
  filter: &DeliveryFilter,
  projects: Option<&[Uuid]>,
  org_wide: bool,
  id: Option<Uuid>,
) -> ApiResult<Vec<Delivery>> {
  let limit = cursor.limit();
  // Spans for the organization's collector ride the outbox but are not
  // deliveries anyone routed; they are never listed.
  Ok(
    sqlx::query_as!(
      Delivery,
      r#"SELECT d.id AS "id!", d.channel_id AS "channel_id?", d.destination AS "destination!", d.kind AS "kind!",
                d.event AS "event!", d.status AS "status!", d.attempts AS "attempts!", d.last_error AS "last_error?",
                d.response_status AS "response_status?", d.latency_ms AS "latency_ms?",
                d.response_excerpt AS "response_excerpt?", d.attempted_at AS "attempted_at?",
                d.incident_id AS "incident_id?", d.incident_title AS "incident_title?",
                d.project_slug AS "project_slug?", d.replay_of AS "replay_of?", d.created_at AS "created_at!",
                d.sent_at AS "sent_at?"
         FROM (
           SELECT n.id, n.channel_id,
                  coalesce(c.name, u.name || ' by ' || CASE n.method WHEN 'sms' THEN 'text' WHEN 'voice' THEN 'call' ELSE n.method END,
                           'Owners and admins') AS destination, n.kind, n.event,
                  CASE WHEN n.status = 'pending' AND n.attempts = 0 THEN 'queued'
                       WHEN n.status = 'pending' THEN 'retrying'
                       WHEN n.status = 'sent' THEN 'delivered' ELSE n.status END AS status,
                  n.attempts, n.last_error, n.response_status, n.latency_ms, n.response_excerpt, n.attempted_at,
                  n.incident_id, i.title AS incident_title, p.slug AS project_slug, n.replay_of, n.created_at,
                  n.sent_at, p.id AS project_id
           FROM notifications n
           LEFT JOIN alert_channels c ON c.id = n.channel_id
           LEFT JOIN users u ON u.id = n.user_id
           LEFT JOIN incidents i ON i.id = n.incident_id
           LEFT JOIN projects p ON p.id = coalesce(i.project_id,
             (SELECT pr.id FROM projects pr WHERE pr.org_id = n.org_id
                AND pr.slug = n.payload->'subject'->>'project' AND n.payload->'subject'->>'kind' IN ('tunnel', 'suite')))
           WHERE n.org_id = $1 AND n.kind <> 'span' AND n.event <> 'operator.heartbeat' AND n.id < $2
             AND ($11::uuid IS NULL OR n.id = $11)
         ) d
         WHERE ($4::text[] IS NULL OR d.status = ANY($4))
           AND ($5::text[] IS NULL OR d.kind = ANY($5))
           AND ($6::uuid IS NULL OR d.channel_id = $6)
           AND ($7::uuid IS NULL OR d.incident_id = $7)
           AND ($8::uuid[] IS NULL OR d.project_id = ANY($8) OR (d.project_id IS NULL AND $9))
           AND ($10::timestamptz IS NULL OR d.created_at >= $10)
           AND ($12::timestamptz IS NULL OR d.created_at < $12)
         ORDER BY d.id DESC LIMIT $3"#,
      org,
      cursor.before(),
      limit + 1,
      some(&filter.status) as Option<&[String]>,
      some(&filter.kind) as Option<&[String]>,
      filter.channel,
      filter.incident,
      projects,
      org_wide,
      filter.since,
      id,
      filter.until,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// List deliveries.
///
/// Every delivery the caller may read across the organization, newest
/// first: those of the projects it reaches and, for anyone but a guest,
/// those about no project.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/deliveries", tag = "alerting",
  params(("org" = String, Path), Cursor, DeliveryFilter), responses((status = 200, body = Page<Delivery>)))]
async fn list_deliveries(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(filter): crate::extract::Query<DeliveryFilter>,
) -> ApiResult<Json<Page<Delivery>>> {
  check(&filter)?;
  let within = Within::reached(&state, &access, &filter.project).await?;
  let rows = page(
    &state,
    access.org_id,
    &cursor,
    &filter,
    within.projects(),
    filter.project.is_empty() && access.org_wide(),
    None,
  )
  .await?;
  Ok(Json(Page::from_overfetch(rows, cursor.limit(), |row| row.id)))
}

/// List a project's deliveries.
///
/// The deliveries of the project's incidents and tunnels, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/deliveries", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), Cursor, DeliveryFilter),
  responses((status = 200, body = Page<Delivery>)))]
async fn list_project_deliveries(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(filter): crate::extract::Query<DeliveryFilter>,
) -> ApiResult<Json<Page<Delivery>>> {
  check(&filter)?;
  let projects = [access.project_id];
  let rows = page(&state, access.org_id, &cursor, &filter, Some(&projects), false, None).await?;
  Ok(Json(Page::from_overfetch(rows, cursor.limit(), |row| row.id)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
  /// Counted from 1.
  pub number: i16,
  pub attempted_at: DateTime<Utc>,
  pub response_status: Option<i16>,
  pub latency_ms: Option<i32>,
  pub response_excerpt: Option<String>,
  pub error: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryDetail {
  #[serde(flatten)]
  pub delivery: Delivery,
  /// Oldest first.
  pub attempts_made: Vec<Attempt>,
  /// What was sent, without credentials: the message for an alert, the
  /// body for a webhook event.
  pub request: Option<Value>,
  pub can: Vec<OrgAction>,
}

/// Get a delivery.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/deliveries/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = DeliveryDetail)))]
async fn get_delivery(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<DeliveryDetail>> {
  let (_, id) = path;
  let delivery = page(
    &state,
    access.org_id,
    &Cursor::default(),
    &DeliveryFilter::default(),
    access.reachable(),
    access.org_wide(),
    Some(id),
  )
  .await?
  .pop()
  .ok_or(ApiError::NotFound("delivery"))?;
  let attempts = sqlx::query_as!(
    Attempt,
    "SELECT attempt AS number, attempted_at, response_status, latency_ms, response_excerpt, error
     FROM notification_attempts WHERE notification_id = $1 ORDER BY attempt",
    id
  )
  .fetch_all(&state.db)
  .await?;
  let request = sqlx::query_scalar!("SELECT request FROM notifications WHERE id = $1", id)
    .fetch_one(&state.db)
    .await?;
  Ok(Json(DeliveryDetail {
    delivery,
    attempts_made: attempts,
    request,
    can: [OrgAction::ChannelsEdit]
      .into_iter()
      .filter(|action| access.require(*action).is_ok())
      .collect(),
  }))
}

/// Send a delivery again.
///
/// Sends a delivery again, as a new entry in the log under the same
/// `webhook-id`, so a receiver that deduplicates sees one message.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/deliveries/{id}/replay", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 201, body = Delivery)))]
async fn replay_delivery(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<(StatusCode, Json<Delivery>)> {
  let (_, id) = path;
  access.require(OrgAction::ChannelsEdit)?;
  let mut tx = state.db.begin().await?;
  let original = sqlx::query!(
    r#"SELECT n.channel_id AS "channel_id!", n.event, c.enabled, c.deleted_at IS NOT NULL AS "deleted!"
       FROM notifications n JOIN alert_channels c ON c.id = n.channel_id
       WHERE n.id = $1 AND n.org_id = $2"#,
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
  let copy = sqlx::query_scalar!(
    "INSERT INTO notifications (org_id, channel_id, incident_id, event, payload, replay_of)
     SELECT org_id, channel_id, incident_id, event, payload, coalesce(replay_of, id)
     FROM notifications WHERE id = $1
     RETURNING id",
    id,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "notification.replayed",
    id,
    json!({ "channelId": original.channel_id, "event": original.event, "replay": copy }),
  )
  .await?;
  tx.commit().await?;
  let delivery = page(
    &state,
    access.org_id,
    &Cursor::default(),
    &DeliveryFilter::default(),
    None,
    true,
    Some(copy),
  )
  .await?
  .pop()
  .ok_or(ApiError::NotFound("delivery"))?;
  Ok((StatusCode::CREATED, Json(delivery)))
}
