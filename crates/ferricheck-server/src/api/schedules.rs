//! On-call schedules: the organization's rotations of who is paged, their
//! overrides, who is on call now, and each person's own shifts and calendar
//! feed. The arithmetic is `crate::oncall`'s.

use std::collections::HashMap;
use std::fmt::Write as _;

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::alert_routes::may_list;
use crate::api::audit;
use crate::api::channels::UsingPolicy;
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::{Auth, ClientIp, OrgAccess};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::oncall::{self, Hours, Shift};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_schedules, create_schedule))
    .routes(routes!(get_schedule, update_schedule, delete_schedule))
    .routes(routes!(restore_schedule))
    .routes(routes!(shifts))
    .routes(routes!(create_override))
    .routes(routes!(delete_override))
    .routes(routes!(on_call_now))
    .routes(routes!(my_shifts))
    .routes(routes!(calendar_token))
}

/// The person's calendar feed, addressed by its token rather than a session,
/// so a calendar app can subscribe.
pub fn calendar_router() -> axum::Router<AppState> {
  axum::Router::new().route("/api/v1/calendar/{token}", axum::routing::get(calendar))
}

/// The most a span asked about may cover.
const MAX_SPAN_DAYS: i64 = 62;

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Person {
  pub user_id: Uuid,
  pub name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OnCall {
  pub user_id: Uuid,
  pub name: String,
  /// When the shift ends, or the next handoff.
  pub until: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
  pub id: Uuid,
  pub name: String,
  /// IANA name; fixed when the schedule is made.
  pub time_zone: String,
  /// Who is on call now; null in a gap.
  pub on_call: Option<OnCall>,
  /// Who takes over next, and when.
  pub next: Option<OnCall>,
  /// Whether nobody is on call at some moment of the next 7 days.
  pub gap: bool,
  /// How many escalation policies page it.
  pub policies: i64,
  pub deleted_at: Option<DateTime<Utc>>,
  pub can: Vec<OrgAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayerInput {
  pub name: String,
  /// The first handoff; shifts follow every `shiftMinutes` from it.
  pub starts_at: DateTime<Utc>,
  /// 60 minutes to 4 weeks.
  pub shift_minutes: u32,
  /// The weekly windows it is on call in; every hour when empty.
  #[serde(default)]
  pub hours: Vec<Hours>,
  /// Members of the organization in the order they take turns.
  pub members: Vec<Uuid>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayerDetail {
  pub id: Uuid,
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub shift_minutes: i32,
  pub hours: Vec<Hours>,
  pub members: Vec<Person>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OverrideDetail {
  pub id: Uuid,
  pub user_id: Uuid,
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  pub created_by: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDetail {
  #[serde(flatten)]
  pub schedule: Schedule,
  /// In order: a later layer wins where both have someone.
  pub layers: Vec<LayerDetail>,
  /// Those not over yet, soonest first.
  pub overrides: Vec<OverrideDetail>,
  pub used_by: Vec<UsingPolicy>,
  /// Whether the caller may take cover in it: they are in its rotations.
  pub may_cover: bool,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleInput {
  pub name: String,
  /// Only when made; UTC unless given.
  pub time_zone: Option<String>,
  pub layers: Vec<LayerInput>,
}

fn rights(access: &OrgAccess) -> Vec<OrgAction> {
  [OrgAction::AlertsEdit]
    .into_iter()
    .filter(|action| access.require(*action).is_ok())
    .collect()
}

async fn names(conn: &mut sqlx::PgConnection, ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, String>> {
  Ok(
    sqlx::query!("SELECT id, name FROM users WHERE id = ANY($1)", ids)
      .fetch_all(&mut *conn)
      .await?
      .into_iter()
      .map(|row| (row.id, row.name))
      .collect(),
  )
}

/// A schedule's status: who now, who next, and whether the week ahead has
/// a gap.
async fn summary(
  conn: &mut sqlx::PgConnection,
  access: &OrgAccess,
  id: Uuid,
  name: String,
  time_zone: String,
  deleted_at: Option<DateTime<Utc>>,
) -> ApiResult<Schedule> {
  let now = oncall::now(&mut *conn).await?;
  let week = now + Duration::days(7);
  let (layers, overrides) = oncall::load(&mut *conn, id, now, week).await?;
  let upcoming = oncall::final_shifts(&layers, &overrides, now, week);
  let people: Vec<Uuid> = upcoming.iter().map(|shift| shift.user_id).collect();
  let named = names(&mut *conn, &people).await?;
  let as_on_call = |shift: &Shift| OnCall {
    user_id: shift.user_id,
    name: named.get(&shift.user_id).cloned().unwrap_or_default(),
    until: shift.ends_at,
  };
  let current = upcoming.first().filter(|shift| shift.starts_at <= now);
  let next = upcoming.iter().find(|shift| shift.starts_at > now).map(|shift| OnCall {
    until: shift.starts_at,
    ..as_on_call(shift)
  });
  let policies = sqlx::query_scalar!(
    r#"SELECT count(DISTINCT policy_id) AS "n!" FROM escalation_targets WHERE schedule_id = $1"#,
    id
  )
  .fetch_one(&mut *conn)
  .await?;
  Ok(Schedule {
    id,
    name,
    time_zone,
    on_call: current.map(as_on_call),
    next,
    gap: !oncall::gaps(&upcoming, now, week).is_empty(),
    policies,
    deleted_at,
    can: rights(access),
  })
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ScheduleFilter {
  /// The deleted schedules that can still be restored, instead of the rest.
  #[serde(default)]
  pub deleted: bool,
}

/// List on-call schedules.
///
/// The organization's schedules, each with who is on call now and next.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/schedules", tag = "alerting",
  params(("org" = String, Path), ScheduleFilter), responses((status = 200, body = Page<Schedule>)))]
async fn list_schedules(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<ScheduleFilter>,
) -> ApiResult<Json<Page<Schedule>>> {
  may_list(&access)?;
  let mut conn = state.db.acquire().await?;
  let rows = sqlx::query!(
    "SELECT id, name, time_zone, deleted_at FROM on_call_schedules
     WHERE org_id = $1 AND (deleted_at IS NOT NULL) = $2 ORDER BY lower(name), id",
    access.org_id,
    filter.deleted,
  )
  .fetch_all(&mut *conn)
  .await?;
  let mut schedules = Vec::with_capacity(rows.len());
  for row in rows {
    schedules.push(summary(&mut conn, &access, row.id, row.name, row.time_zone, row.deleted_at).await?);
  }
  Ok(Json(Page::all(schedules)))
}

async fn detail(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<ScheduleDetail> {
  let mut conn = state.db.acquire().await?;
  let row = sqlx::query!(
    "SELECT id, name, time_zone, deleted_at FROM on_call_schedules WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&mut *conn)
  .await?
  .ok_or(ApiError::NotFound("schedule"))?;
  let schedule = summary(&mut conn, access, row.id, row.name, row.time_zone, row.deleted_at).await?;
  let layers = sqlx::query!(
    r#"SELECT l.id, l.name, l.starts_at, l.shift_minutes, l.hours,
              coalesce((SELECT jsonb_agg(jsonb_build_object('userId', u.id, 'name', u.name) ORDER BY m.position)
                        FROM on_call_layer_members m JOIN users u ON u.id = m.user_id WHERE m.layer_id = l.id), '[]')
                AS "members!"
       FROM on_call_layers l WHERE l.schedule_id = $1 AND l.effective_to IS NULL ORDER BY l.position"#,
    id
  )
  .fetch_all(&mut *conn)
  .await?;
  let mut details = Vec::with_capacity(layers.len());
  let mut members = Vec::new();
  for layer in layers {
    let people: Vec<serde_json::Value> = serde_json::from_value(layer.members).map_err(anyhow::Error::from)?;
    let people: Vec<Person> = people
      .into_iter()
      .filter_map(|p| {
        Some(Person {
          user_id: p["userId"].as_str()?.parse().ok()?,
          name: p["name"].as_str()?.to_owned(),
        })
      })
      .collect();
    members.extend(people.iter().map(|p| p.user_id));
    details.push(LayerDetail {
      id: layer.id,
      name: layer.name,
      starts_at: layer.starts_at,
      shift_minutes: layer.shift_minutes,
      hours: serde_json::from_value(layer.hours).map_err(anyhow::Error::from)?,
      members: people,
    });
  }
  let overrides = sqlx::query_as!(
    OverrideDetail,
    r#"SELECT o.id, o.user_id, u.name, o.starts_at, o.ends_at, b.name AS "created_by?"
       FROM on_call_overrides o JOIN users u ON u.id = o.user_id LEFT JOIN users b ON b.id = o.created_by
       WHERE o.schedule_id = $1 AND o.ends_at > now() ORDER BY o.starts_at, o.id"#,
    id
  )
  .fetch_all(&mut *conn)
  .await?;
  let used_by = sqlx::query_as!(
    UsingPolicy,
    r#"SELECT p.id, p.name, array_agg(DISTINCT t.position + 1 ORDER BY t.position + 1) AS "steps!: Vec<i32>"
       FROM escalation_targets t JOIN escalation_policies p ON p.id = t.policy_id
       WHERE t.schedule_id = $1 GROUP BY p.id, p.name ORDER BY lower(p.name)"#,
    id
  )
  .fetch_all(&mut *conn)
  .await?;
  let may_cover = access.actor.user_id().is_some_and(|me| members.contains(&me));
  Ok(ScheduleDetail {
    schedule,
    layers: details,
    overrides,
    used_by,
    may_cover,
  })
}

/// Get an on-call schedule.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/schedules/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = ScheduleDetail)))]
async fn get_schedule(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<ScheduleDetail>> {
  may_list(&access)?;
  Ok(Json(detail(&state, &access, path.1).await?))
}

fn valid_time(text: &str) -> bool {
  let Some((h, m)) = text.split_once(':') else {
    return false;
  };
  h.len() == 2 && m.len() == 2 && matches!((h.parse::<u8>(), m.parse::<u8>()), (Ok(h), Ok(m)) if h < 24 && m < 60)
}

/// The layers once their numbers are in range and their members belong to
/// the organization.
async fn validate_layers(state: &AppState, org: Uuid, layers: &[LayerInput]) -> ApiResult<()> {
  if layers.is_empty() || layers.len() > 10 {
    return Err(ApiError::invalid("layers", "between 1 and 10 layers"));
  }
  for (index, layer) in layers.iter().enumerate() {
    if layer.name.trim().is_empty() || layer.name.trim().chars().count() > 80 {
      return Err(ApiError::invalid(
        format!("layers.{index}.name"),
        "name each layer, in 80 characters at most",
      ));
    }
    if !(60..=40_320).contains(&layer.shift_minutes) {
      return Err(ApiError::invalid(
        format!("layers.{index}.shiftMinutes"),
        "a shift lasts an hour to four weeks",
      ));
    }
    if layer.members.is_empty() || layer.members.len() > 50 {
      return Err(ApiError::invalid(
        format!("layers.{index}.members"),
        "between 1 and 50 people take turns",
      ));
    }
    if layer
      .hours
      .iter()
      .any(|h| h.day > 6 || !valid_time(&h.from) || !valid_time(&h.to))
    {
      return Err(ApiError::invalid(
        format!("layers.{index}.hours"),
        "each window is a day from 0 (Monday) to 6 and times as HH:MM",
      ));
    }
    let members = sqlx::query_scalar!(
      r#"SELECT count(DISTINCT user_id) AS "n!" FROM memberships WHERE org_id = $1 AND user_id = ANY($2)"#,
      org,
      &layer.members,
    )
    .fetch_one(&state.db)
    .await?;
    let mut distinct = layer.members.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if usize::try_from(members).unwrap_or(0) != distinct.len() {
      return Err(ApiError::invalid(
        format!("layers.{index}.members"),
        "everyone on call must be a member of the organization",
      ));
    }
  }
  Ok(())
}

/// Ends the schedule's current layers now and starts these from now on, so
/// shifts already past stay as they were.
async fn write_layers(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  schedule: Uuid,
  layers: &[LayerInput],
) -> ApiResult<()> {
  sqlx::query!(
    "DELETE FROM on_call_layers WHERE schedule_id = $1 AND effective_from >= now()",
    schedule
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "UPDATE on_call_layers SET effective_to = now() WHERE schedule_id = $1 AND effective_to IS NULL",
    schedule
  )
  .execute(&mut **tx)
  .await?;
  for (position, layer) in layers.iter().enumerate() {
    let id = sqlx::query_scalar!(
      "INSERT INTO on_call_layers (schedule_id, position, name, starts_at, shift_minutes, hours)
       VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
      schedule,
      i16::try_from(position).unwrap_or(i16::MAX),
      layer.name.trim(),
      layer.starts_at,
      i32::try_from(layer.shift_minutes).unwrap_or(i32::MAX),
      serde_json::to_value(&layer.hours).map_err(anyhow::Error::from)?,
    )
    .fetch_one(&mut **tx)
    .await?;
    for (ordinal, member) in layer.members.iter().enumerate() {
      sqlx::query!(
        "INSERT INTO on_call_layer_members (layer_id, position, user_id) VALUES ($1, $2, $3)",
        id,
        i16::try_from(ordinal).unwrap_or(i16::MAX),
        member,
      )
      .execute(&mut **tx)
      .await?;
    }
  }
  Ok(())
}

/// Create an on-call schedule.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/schedules", tag = "alerting", params(("org" = String, Path)),
  request_body = ScheduleInput, responses((status = 201, body = ScheduleDetail)))]
async fn create_schedule(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<ScheduleInput>,
) -> ApiResult<(StatusCode, Json<ScheduleDetail>)> {
  access.require(OrgAction::AlertsEdit)?;
  let name = required("name", &input.name, 80)?;
  let zone = input.time_zone.as_deref().map_or("UTC", str::trim).to_owned();
  let known = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1) AS "known!""#,
    zone
  )
  .fetch_one(&state.db)
  .await?;
  if !known {
    return Err(ApiError::invalid("timeZone", format!("unknown time zone {zone}")));
  }
  validate_layers(&state, access.org_id, &input.layers).await?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO on_call_schedules (org_id, name, time_zone) VALUES ($1, $2, $3) RETURNING id",
    access.org_id,
    name,
    zone,
  )
  .fetch_one(&mut *tx)
  .await?;
  write_layers(&mut tx, id, &input.layers).await?;
  audit::record(
    &mut *tx,
    &access,
    "schedule.created",
    id,
    json!({ "name": name, "timeZone": zone }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "scheduleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(detail(&state, &access, id).await?)))
}

/// Replace an on-call schedule.
///
/// Renames the schedule and replaces its layers from now on; its time zone
/// stays.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/schedules/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ScheduleInput,
  responses((status = 200, body = ScheduleDetail)))]
async fn update_schedule(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<ScheduleInput>,
) -> ApiResult<Json<ScheduleDetail>> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let name = required("name", &input.name, 80)?;
  validate_layers(&state, access.org_id, &input.layers).await?;
  let mut tx = state.db.begin().await?;
  let zone = sqlx::query_scalar!(
    "UPDATE on_call_schedules SET name = $3 WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL RETURNING time_zone",
    id,
    access.org_id,
    name,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("schedule"))?;
  if input.time_zone.as_deref().is_some_and(|given| given.trim() != zone) {
    return Err(ApiError::invalid(
      "timeZone",
      "a schedule keeps the time zone it was made in; make another for a different one",
    ));
  }
  write_layers(&mut tx, id, &input.layers).await?;
  audit::record(&mut *tx, &access, "schedule.updated", id, json!({ "name": name })).await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "scheduleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(detail(&state, &access, id).await?))
}

/// Delete an on-call schedule.
///
/// Refused while an escalation policy pages the schedule; otherwise it is
/// deleted softly, restorable for 30 days.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/schedules/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete_schedule(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "SELECT name FROM on_call_schedules WHERE id = $1 AND org_id = $2 AND deleted_at IS NULL FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("schedule"))?;
  let policies = sqlx::query_scalar!(
    "SELECT DISTINCT p.name FROM escalation_targets t JOIN escalation_policies p ON p.id = t.policy_id
     WHERE t.schedule_id = $1 ORDER BY p.name",
    id
  )
  .fetch_all(&mut *tx)
  .await?;
  if !policies.is_empty() {
    return Err(ApiError::Conflict(format!(
      "{name} is paged by the escalation {} {}; take it out of {} first",
      if policies.len() == 1 { "policy" } else { "policies" },
      policies.join(", "),
      if policies.len() == 1 { "it" } else { "them" },
    )));
  }
  sqlx::query!(
    "UPDATE on_call_schedules SET deleted_at = now(), deleted_by = $2 WHERE id = $1",
    id,
    access.actor.user_id()
  )
  .execute(&mut *tx)
  .await?;
  audit::record(&mut *tx, &access, "schedule.deleted", id, json!({ "name": name })).await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "scheduleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Restore an on-call schedule.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/schedules/{id}/restore", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = ScheduleDetail)))]
async fn restore_schedule(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<ScheduleDetail>> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let mut tx = state.db.begin().await?;
  let restored = sqlx::query_scalar!(
    "UPDATE on_call_schedules SET deleted_at = NULL, deleted_by = NULL
     WHERE id = $1 AND org_id = $2 AND deleted_at IS NOT NULL RETURNING name",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("schedule"))?;
  audit::record(&mut *tx, &access, "schedule.restored", id, json!({ "name": restored })).await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "scheduleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(detail(&state, &access, id).await?))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Span {
  pub from: DateTime<Utc>,
  pub to: DateTime<Utc>,
}

fn checked(span: &Span) -> ApiResult<()> {
  if span.to <= span.from || span.to - span.from > Duration::days(MAX_SPAN_DAYS) {
    return Err(ApiError::invalid(
      "to",
      format!("a span ends after it starts, within {MAX_SPAN_DAYS} days"),
    ));
  }
  Ok(())
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayerShifts {
  pub id: Uuid,
  pub name: String,
  pub shifts: Vec<Shift>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shifts {
  /// Each layer in effect over the span, in order.
  pub layers: Vec<LayerShifts>,
  /// The overrides over the span.
  pub overrides: Vec<Shift>,
  /// Who is on call: the result of the layers and overrides.
  pub on_call: Vec<Shift>,
  pub gaps: Vec<Gap>,
  /// Everyone named in the shifts.
  pub people: Vec<Person>,
}

/// List a schedule's shifts.
///
/// The schedule's shifts over a span of up to 62 days: each layer's, the
/// overrides, and who is on call as the result.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/schedules/{id}/shifts", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path), Span), responses((status = 200, body = Shifts)))]
async fn shifts(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(span): Query<Span>,
) -> ApiResult<Json<Shifts>> {
  let (_, id) = path;
  may_list(&access)?;
  checked(&span)?;
  let mut conn = state.db.acquire().await?;
  let exists = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM on_call_schedules WHERE id = $1 AND org_id = $2) AS "x!""#,
    id,
    access.org_id
  )
  .fetch_one(&mut *conn)
  .await?;
  if !exists {
    return Err(ApiError::NotFound("schedule"));
  }
  let (layers, overrides) = oncall::load(&mut conn, id, span.from, span.to).await?;
  let names_of = sqlx::query!("SELECT id, name FROM on_call_layers WHERE schedule_id = $1", id)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect::<HashMap<_, _>>();
  let on_call = oncall::final_shifts(&layers, &overrides, span.from, span.to);
  // A gap is a coverage problem ahead: before now, nobody can be paged
  // anyway, and the schedule may not have existed yet.
  let now = oncall::now(&mut conn).await?;
  let gaps = oncall::gaps(&on_call, span.from.max(now).min(span.to), span.to)
    .into_iter()
    .map(|(starts_at, ends_at)| Gap { starts_at, ends_at })
    .collect();
  let per_layer: Vec<LayerShifts> = layers
    .iter()
    .map(|layer| LayerShifts {
      id: layer.id,
      name: names_of.get(&layer.id).cloned().unwrap_or_default(),
      shifts: oncall::layer_shifts(layer, span.from, span.to),
    })
    .collect();
  let overrides: Vec<Shift> = overrides
    .iter()
    .map(|o| Shift {
      starts_at: o.starts_at.max(span.from),
      ends_at: o.ends_at.min(span.to),
      user_id: o.user,
    })
    .collect();
  let mut everyone: Vec<Uuid> = per_layer
    .iter()
    .flat_map(|layer| layer.shifts.iter().map(|s| s.user_id))
    .chain(overrides.iter().map(|s| s.user_id))
    .collect();
  everyone.sort_unstable();
  everyone.dedup();
  let mut people: Vec<Person> = names(&mut conn, &everyone)
    .await?
    .into_iter()
    .map(|(user_id, name)| Person { user_id, name })
    .collect();
  people.sort_by(|a, b| a.name.cmp(&b.name));
  Ok(Json(Shifts {
    layers: per_layer,
    overrides,
    on_call,
    gaps,
    people,
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OverrideInput {
  pub user_id: Uuid,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
}

/// Add an on-call override.
///
/// Puts someone on call over every layer for a while. Admins put anyone;
/// a member in the schedule's rotations may put themselves, taking cover.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/schedules/{id}/overrides", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = OverrideInput,
  responses((status = 201, body = ScheduleDetail)))]
async fn create_override(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<OverrideInput>,
) -> ApiResult<(StatusCode, Json<ScheduleDetail>)> {
  let (_, id) = path;
  let current = detail(&state, &access, id).await?;
  if current.schedule.deleted_at.is_some() {
    return Err(ApiError::NotFound("schedule"));
  }
  let covering_self =
    access.actor.user_id() == Some(input.user_id) && current.may_cover && access.role.at_least(Role::Member);
  if !covering_self {
    access.require(OrgAction::AlertsEdit)?;
  }
  if input.ends_at <= input.starts_at {
    return Err(ApiError::invalid("endsAt", "an override ends after it starts"));
  }
  if input.ends_at <= Utc::now() {
    return Err(ApiError::invalid("endsAt", "an override ends in the future"));
  }
  let member = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM memberships WHERE org_id = $1 AND user_id = $2) AS "x!""#,
    access.org_id,
    input.user_id
  )
  .fetch_one(&state.db)
  .await?;
  if !member {
    return Err(ApiError::invalid("userId", "not a member of the organization"));
  }
  let mut tx = state.db.begin().await?;
  let created = sqlx::query_scalar!(
    "INSERT INTO on_call_overrides (schedule_id, user_id, starts_at, ends_at, created_by)
     VALUES ($1, $2, $3, $4, $5) RETURNING id",
    id,
    input.user_id,
    input.starts_at,
    input.ends_at,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "schedule.override_added",
    id,
    json!({ "override": created, "userId": input.user_id, "startsAt": input.starts_at, "endsAt": input.ends_at }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "scheduleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(detail(&state, &access, id).await?)))
}

/// Remove an on-call override.
///
/// Removes an override: an admin's, or the person's own.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/schedules/{id}/overrides/{override_id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path), ("override_id" = Uuid, Path)), responses((status = 204)))]
async fn delete_override(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id, override_id) = path;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    "SELECT o.user_id FROM on_call_overrides o JOIN on_call_schedules s ON s.id = o.schedule_id
     WHERE o.id = $1 AND o.schedule_id = $2 AND s.org_id = $3 FOR UPDATE OF o",
    override_id,
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("override"))?;
  if access.actor.user_id() != Some(row.user_id) {
    access.require(OrgAction::AlertsEdit)?;
  }
  sqlx::query!("DELETE FROM on_call_overrides WHERE id = $1", override_id)
    .execute(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "schedule.override_removed",
    id,
    json!({ "override": override_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "scheduleId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OnCallNow {
  pub schedule_id: Uuid,
  pub schedule_name: String,
  /// Null in a gap.
  pub on_call: Option<OnCall>,
}

/// Get who is on call.
///
/// Who is on call now in each of the organization's schedules.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/on-call", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Page<OnCallNow>)))]
async fn on_call_now(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<OnCallNow>>> {
  may_list(&access)?;
  let schedules = list_schedules(State(state), access, Query(ScheduleFilter::default()))
    .await?
    .0
    .items;
  Ok(Json(Page::all(
    schedules
      .into_iter()
      .map(|schedule| OnCallNow {
        schedule_id: schedule.id,
        schedule_name: schedule.name,
        on_call: schedule.on_call,
      })
      .collect(),
  )))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MyShift {
  pub org_slug: String,
  pub schedule_id: Uuid,
  pub schedule_name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
}

/// The person's own shifts, in every organization whose network allowlist
/// admits `asked_from` (the address asking, or the one a calendar feed was
/// made from), from `from` up to 62 days on.
async fn shifts_of(
  state: &AppState,
  user: Uuid,
  asked_from: Option<std::net::IpAddr>,
  from: DateTime<Utc>,
  to: DateTime<Utc>,
) -> ApiResult<Vec<MyShift>> {
  let address = asked_from.map(|ip| ip.to_canonical().to_string());
  let mut conn = state.db.acquire().await?;
  let schedules = sqlx::query!(
    r#"SELECT DISTINCT s.id, s.name, o.slug FROM on_call_schedules s
       JOIN organizations o ON o.id = s.org_id
       JOIN memberships m ON m.org_id = s.org_id AND m.user_id = $1 AND m.suspended_at IS NULL
       WHERE s.deleted_at IS NULL AND org_network_admits(o.id, $2::text::inet)
         AND (EXISTS (SELECT 1 FROM on_call_layers l JOIN on_call_layer_members lm ON lm.layer_id = l.id
                      WHERE l.schedule_id = s.id AND lm.user_id = $1)
              OR EXISTS (SELECT 1 FROM on_call_overrides ov WHERE ov.schedule_id = s.id AND ov.user_id = $1))"#,
    user,
    address,
  )
  .fetch_all(&mut *conn)
  .await?;
  let mut mine = Vec::new();
  for schedule in schedules {
    let (layers, overrides) = oncall::load(&mut conn, schedule.id, from, to).await?;
    mine.extend(
      oncall::final_shifts(&layers, &overrides, from, to)
        .into_iter()
        .filter(|shift| shift.user_id == user)
        .map(|shift| MyShift {
          org_slug: schedule.slug.clone(),
          schedule_id: schedule.id,
          schedule_name: schedule.name.clone(),
          starts_at: shift.starts_at,
          ends_at: shift.ends_at,
        }),
    );
  }
  mine.sort_by_key(|shift| shift.starts_at);
  Ok(mine)
}

/// List your shifts.
///
/// The caller's own shifts over the next 30 days, in every organization
/// whose allowlist admits the address asking.
#[utoipa::path(get, path = "/api/v1/me/shifts", tag = "auth", responses((status = 200, body = Page<MyShift>)))]
async fn my_shifts(State(state): State<AppState>, auth: Auth, ip: ClientIp) -> ApiResult<Json<Page<MyShift>>> {
  let user = auth.user()?;
  let now = Utc::now();
  Ok(Json(Page::all(
    shifts_of(&state, user, ip.0, now, now + Duration::days(30)).await?,
  )))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalendarFeed {
  /// A calendar app subscribes to it; shown this once, and a new one
  /// replaces it.
  pub url: String,
}

/// Make a calendar feed of your shifts.
///
/// Makes the caller a new calendar feed URL of their shifts, replacing any
/// before it. The feed carries an organization with a network allowlist
/// only if the list admits the address the URL is made from.
#[utoipa::path(post, path = "/api/v1/me/calendar-token", tag = "auth", responses((status = 200, body = CalendarFeed)))]
async fn calendar_token(State(state): State<AppState>, auth: Auth, ip: ClientIp) -> ApiResult<Json<CalendarFeed>> {
  let user = auth.user()?;
  let token = crate::crypto::new_token("fcc");
  sqlx::query!(
    "INSERT INTO calendar_tokens (user_id, token_hash, minted_from) VALUES ($1, $2, $3::text::inet)
     ON CONFLICT (user_id) DO UPDATE SET token_hash = EXCLUDED.token_hash, minted_from = EXCLUDED.minted_from,
                                         created_at = now()",
    user,
    crate::crypto::hash_token(&token),
    ip.0.map(|ip| ip.to_canonical().to_string()),
  )
  .execute(&state.db)
  .await?;
  Ok(Json(CalendarFeed {
    url: state.config.link(&format!("/api/v1/calendar/{token}")),
  }))
}

fn ics_time(at: DateTime<Utc>) -> String {
  at.format("%Y%m%dT%H%M%SZ").to_string()
}

/// The feed: the person's shifts from a week ago to 60 days on, as
/// iCalendar. Calendar servers read it from anywhere, so it is judged by the
/// address it was made from, not the one reading it.
async fn calendar(State(state): State<AppState>, Path(token): Path<String>) -> Response {
  let (user, minted_from) = match sqlx::query!(
    r#"SELECT user_id, host(minted_from) AS minted_from FROM calendar_tokens WHERE token_hash = $1"#,
    crate::crypto::hash_token(&token)
  )
  .fetch_optional(&state.db)
  .await
  {
    Ok(Some(row)) => (row.user_id, row.minted_from.and_then(|ip| ip.parse().ok())),
    Ok(None) => return StatusCode::NOT_FOUND.into_response(),
    Err(error) => return ApiError::from(error).into_response(),
  };
  let now = Utc::now();
  let shifts = match shifts_of(
    &state,
    user,
    minted_from,
    now - Duration::days(7),
    now + Duration::days(55),
  )
  .await
  {
    Ok(shifts) => shifts,
    Err(error) => return error.into_response(),
  };
  let mut body =
    String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//ferricheck//on call//EN\r\nX-WR-CALNAME:On call\r\n");
  for shift in shifts {
    let _ = write!(
      body,
      "BEGIN:VEVENT\r\nUID:{}-{}@ferricheck\r\nDTSTAMP:{}\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:On call: {}\r\nURL:{}\r\nEND:VEVENT\r\n",
      shift.schedule_id,
      shift.starts_at.timestamp(),
      ics_time(now),
      ics_time(shift.starts_at),
      ics_time(shift.ends_at),
      shift.schedule_name.replace([',', ';'], " "),
      state
        .config
        .link(&format!("/{}/alerts/on-call/{}", shift.org_slug, shift.schedule_id)),
    );
  }
  body.push_str("END:VCALENDAR\r\n");
  ([(header::CONTENT_TYPE, "text/calendar; charset=utf-8")], body).into_response()
}
