use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::non_empty;
use crate::auth::{ClientIp, OrgAccess};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Window {
  pub id: Uuid,
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  /// Empty: every check.
  pub check_ids: Vec<Uuid>,
  pub active: bool,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/maintenance", tag = "maintenance", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Window>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Window>>> {
  let windows = sqlx::query_as!(
    Window,
    r#"SELECT id, name, starts_at, ends_at, check_ids, (starts_at <= now() AND ends_at > now()) AS "active!"
       FROM maintenance_windows WHERE org_id = $1 AND ends_at > now() - interval '30 days' ORDER BY starts_at DESC"#,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(windows))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WindowInput {
  pub name: String,
  pub starts_at: DateTime<Utc>,
  pub ends_at: DateTime<Utc>,
  #[serde(default)]
  pub check_ids: Vec<Uuid>,
}

fn check_window(input: &WindowInput) -> ApiResult<String> {
  let name = non_empty("name", &input.name, 120)?;
  if input.ends_at <= input.starts_at {
    return Err(ApiError::Unprocessable("a window ends after it starts".to_owned()));
  }
  if input.ends_at - input.starts_at > chrono::Duration::days(31) {
    return Err(ApiError::Unprocessable("a window lasts at most 31 days".to_owned()));
  }
  Ok(name)
}

async fn checks_owned(state: &AppState, org: Uuid, checks: &[Uuid]) -> ApiResult<()> {
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM checks WHERE org_id = $1 AND id = ANY($2)"#,
    org,
    checks
  )
  .fetch_one(&state.db)
  .await?;
  if usize::try_from(found).unwrap_or(0) != checks.len() {
    return Err(ApiError::Unprocessable("unknown check".to_owned()));
  }
  Ok(())
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/maintenance", tag = "maintenance", params(("org" = String, Path)),
  request_body = WindowInput, responses((status = 201, body = Window)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Json(input): Json<WindowInput>,
) -> ApiResult<(StatusCode, Json<Window>)> {
  access.write()?;
  let name = check_window(&input)?;
  checks_owned(&state, access.org_id, &input.check_ids).await?;
  let mut tx = state.db.begin().await?;
  let window = sqlx::query_as!(
    Window,
    r#"INSERT INTO maintenance_windows (org_id, name, starts_at, ends_at, check_ids) VALUES ($1, $2, $3, $4, $5)
       RETURNING id, name, starts_at, ends_at, check_ids, (starts_at <= now() AND ends_at > now()) AS "active!""#,
    access.org_id,
    name,
    input.starts_at,
    input.ends_at,
    &input.check_ids,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    ip,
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
  access.write()?;
  let name = check_window(&input)?;
  checks_owned(&state, access.org_id, &input.check_ids).await?;
  let window = sqlx::query_as!(
    Window,
    r#"UPDATE maintenance_windows SET name = $3, starts_at = $4, ends_at = $5, check_ids = $6
       WHERE id = $1 AND org_id = $2
       RETURNING id, name, starts_at, ends_at, check_ids, (starts_at <= now() AND ends_at > now()) AS "active!""#,
    id,
    access.org_id,
    name,
    input.starts_at,
    input.ends_at,
    &input.check_ids,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("maintenance window"))?;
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
  access.write()?;
  sqlx::query!(
    "DELETE FROM maintenance_windows WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&state.db)
  .await?;
  Ok(StatusCode::NO_CONTENT)
}
