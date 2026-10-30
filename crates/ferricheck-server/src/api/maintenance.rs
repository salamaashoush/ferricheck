use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::checks::normalize_tags;
use crate::api::types::required;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_window, update, delete))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Recurrence {
  /// Once, from `startsAt` to `endsAt`.
  #[default]
  None,
  /// Every day at the first occurrence's time of day in the window's time zone.
  Daily,
  /// Every week on the first occurrence's weekday and time.
  Weekly,
}

impl Recurrence {
  const fn as_str(self) -> &'static str {
    match self {
      Self::None => "none",
      Self::Daily => "daily",
      Self::Weekly => "weekly",
    }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Window {
  pub id: Uuid,
  pub name: String,
  /// The first occurrence.
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  /// With `tags` empty too: every check.
  pub check_ids: Vec<Uuid>,
  /// Covers every check carrying any of these.
  pub tags: Vec<String>,
  #[schema(value_type = Recurrence)]
  pub recurrence: String,
  /// IANA name; recurring windows repeat at the same local time in it.
  pub timezone: String,
  pub active: bool,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/maintenance", tag = "maintenance", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Window>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Window>>> {
  let windows = sqlx::query_as!(
    Window,
    r#"SELECT id, name, starts_at, ends_at, check_ids, tags, recurrence, timezone,
              maintenance_active(w, now()) AS "active!"
       FROM maintenance_windows w
       WHERE org_id = $1 AND (recurrence <> 'none' OR ends_at > now() - interval '30 days')
       ORDER BY starts_at DESC"#,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(windows))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Window)))]
async fn get_window(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Window>> {
  let (_, id) = path;
  let window = sqlx::query_as!(
    Window,
    r#"SELECT id, name, starts_at, ends_at, check_ids, tags, recurrence, timezone,
              maintenance_active(w, now()) AS "active!"
       FROM maintenance_windows w WHERE id = $1 AND org_id = $2"#,
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("maintenance window"))?;
  Ok(Json(window))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WindowInput {
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  #[serde(default)]
  pub check_ids: Vec<Uuid>,
  #[serde(default)]
  pub tags: Vec<String>,
  #[serde(default)]
  pub recurrence: Recurrence,
  /// Defaults to UTC.
  pub timezone: Option<String>,
}

struct Valid {
  name: String,
  tags: Vec<String>,
  timezone: String,
}

async fn check_window(state: &AppState, org: Uuid, input: &WindowInput) -> ApiResult<Valid> {
  let name = required("name", &input.name, 120)?;
  if input.ends_at <= input.starts_at {
    return Err(ApiError::invalid("endsAt", "a window ends after it starts"));
  }
  let length = input.ends_at - input.starts_at;
  if length > chrono::Duration::days(31) {
    return Err(ApiError::invalid("endsAt", "a window lasts at most 31 days"));
  }
  match input.recurrence {
    Recurrence::Daily if length >= chrono::Duration::days(1) => {
      return Err(ApiError::invalid("endsAt", "a daily window lasts less than a day"));
    },
    Recurrence::Weekly if length >= chrono::Duration::days(7) => {
      return Err(ApiError::invalid("endsAt", "a weekly window lasts less than a week"));
    },
    _ => {},
  }
  let tags = normalize_tags(&input.tags)?;
  let timezone = input.timezone.as_deref().map_or("UTC", str::trim).to_owned();
  let known = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1) AS "known!""#,
    timezone
  )
  .fetch_one(&state.db)
  .await?;
  if !known {
    return Err(ApiError::invalid("timezone", format!("unknown time zone `{timezone}`")));
  }
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM checks WHERE org_id = $1 AND id = ANY($2)"#,
    org,
    &input.check_ids
  )
  .fetch_one(&state.db)
  .await?;
  if usize::try_from(found).unwrap_or(0) != input.check_ids.len() {
    return Err(ApiError::invalid("checkIds", "unknown check"));
  }
  Ok(Valid { name, tags, timezone })
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/maintenance", tag = "maintenance", params(("org" = String, Path)),
  request_body = WindowInput, responses((status = 201, body = Window)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<WindowInput>,
) -> ApiResult<(StatusCode, Json<Window>)> {
  access.require(OrgAction::AlertsEdit)?;
  let valid = check_window(&state, access.org_id, &input).await?;
  let mut tx = state.db.begin().await?;
  let window = sqlx::query_as!(
    Window,
    r#"INSERT INTO maintenance_windows AS w (org_id, name, starts_at, ends_at, check_ids, tags, recurrence, timezone)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
       RETURNING id, name, starts_at, ends_at, check_ids, tags, recurrence, timezone,
                 maintenance_active(w, now()) AS "active!""#,
    access.org_id,
    valid.name,
    input.starts_at,
    input.ends_at,
    &input.check_ids,
    &valid.tags,
    input.recurrence.as_str(),
    valid.timezone,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "maintenance.created",
    window.id,
    json!({ "name": window.name }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(window)))
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = WindowInput, responses((status = 200, body = Window)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<WindowInput>,
) -> ApiResult<Json<Window>> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let valid = check_window(&state, access.org_id, &input).await?;
  let mut tx = state.db.begin().await?;
  let window = sqlx::query_as!(
    Window,
    r#"UPDATE maintenance_windows w SET name = $3, starts_at = $4, ends_at = $5, check_ids = $6, tags = $7,
              recurrence = $8, timezone = $9
       WHERE id = $1 AND org_id = $2
       RETURNING id, name, starts_at, ends_at, check_ids, tags, recurrence, timezone,
                 maintenance_active(w, now()) AS "active!""#,
    id,
    access.org_id,
    valid.name,
    input.starts_at,
    input.ends_at,
    &input.check_ids,
    &valid.tags,
    input.recurrence.as_str(),
    valid.timezone,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("maintenance window"))?;
  audit::record(
    &mut *tx,
    &access,
    "maintenance.updated",
    window.id,
    json!({ "name": window.name }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(window))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/maintenance/{id}", tag = "maintenance",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM maintenance_windows WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() > 0 {
    audit::record(&mut *tx, &access, "maintenance.deleted", id, json!({})).await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
