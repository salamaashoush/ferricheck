//! Notices posted on a status page by hand.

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
use crate::api::types::non_empty;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::changed;
use super::pages::visible;

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_notices, create_notice))
    .routes(routes!(update_notice, delete_notice))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
  pub id: Uuid,
  pub title: String,
  /// `investigating`, `identified`, `monitoring`, `resolved`, `scheduled`.
  pub status: String,
  /// `none`, `minor`, `major`, `critical`.
  pub impact: String,
  pub body: String,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct NoticeInput {
  pub title: String,
  pub status: String,
  pub impact: String,
  #[serde(default)]
  pub body: String,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/notices", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<Notice>)))]
async fn list_notices(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Vec<Notice>>> {
  let (_, id) = path;
  visible(&state, &access, id).await?;
  let notices = sqlx::query_as!(
    Notice,
    "SELECT n.id, n.title, n.status, n.impact, n.body, n.created_at, n.updated_at, n.resolved_at
     FROM status_page_notices n JOIN status_pages p ON p.id = n.page_id
     WHERE n.page_id = $1 AND p.org_id = $2 ORDER BY n.id DESC LIMIT 100",
    id,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(notices))
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/notices", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = NoticeInput, responses((status = 201, body = Notice)))]
async fn create_notice(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<NoticeInput>,
) -> ApiResult<(StatusCode, Json<Notice>)> {
  let (_, id) = path;
  access.require(OrgAction::NoticesPost)?;
  let title = non_empty("title", &input.title, 200)?;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_pages WHERE id = $1 AND org_id = $2) AS "e!""#,
    id,
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("status page"));
  }
  let mut tx = state.db.begin().await?;
  let notice = sqlx::query_as!(
    Notice,
    "INSERT INTO status_page_notices (page_id, title, status, impact, body, resolved_at)
     VALUES ($1, $2, $3, $4, $5, CASE WHEN $3 = 'resolved' THEN now() END)
     RETURNING id, title, status, impact, body, created_at, updated_at, resolved_at",
    id,
    title,
    input.status,
    input.impact,
    input.body.trim(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.notice_created",
    notice.id,
    json!({ "pageId": id, "title": notice.title, "status": notice.status, "impact": notice.impact }),
  )
  .await?;
  changed(&mut tx, access.org_id, id).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(notice)))
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/notices/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = NoticeInput, responses((status = 200, body = Notice)))]
async fn update_notice(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<NoticeInput>,
) -> ApiResult<Json<Notice>> {
  let (_, id) = path;
  access.require(OrgAction::NoticesPost)?;
  let title = non_empty("title", &input.title, 200)?;
  let mut tx = state.db.begin().await?;
  let page = notice_page(&mut tx, access.org_id, id).await?;
  let notice = sqlx::query_as!(
    Notice,
    "UPDATE status_page_notices n SET title = $3, status = $4, impact = $5, body = $6, updated_at = now(),
            resolved_at = CASE WHEN $4 = 'resolved' THEN coalesce(n.resolved_at, now()) END
     FROM status_pages p WHERE n.id = $1 AND p.id = n.page_id AND p.org_id = $2
     RETURNING n.id, n.title, n.status, n.impact, n.body, n.created_at, n.updated_at, n.resolved_at",
    id,
    access.org_id,
    title,
    input.status,
    input.impact,
    input.body.trim(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("notice"))?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.notice_updated",
    id,
    json!({ "title": notice.title, "status": notice.status, "impact": notice.impact }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(notice))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/notices/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_notice(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::NoticesPost)?;
  let mut tx = state.db.begin().await?;
  let page = notice_page(&mut tx, access.org_id, id).await?;
  let deleted = sqlx::query!(
    "DELETE FROM status_page_notices n USING status_pages p WHERE n.id = $1 AND p.id = n.page_id AND p.org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() > 0 {
    audit::record(&mut *tx, &access, "status_page.notice_deleted", id, json!({})).await?;
  }
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

async fn notice_page(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, org: Uuid, id: Uuid) -> ApiResult<Uuid> {
  sqlx::query_scalar!(
    "SELECT n.page_id FROM status_page_notices n JOIN status_pages p ON p.id = n.page_id WHERE n.id = $1 AND p.org_id = $2",
    id,
    org
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("notice"))
}
