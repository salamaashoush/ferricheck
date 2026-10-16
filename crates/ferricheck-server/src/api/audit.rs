use axum::Json;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::Serialize;
use sqlx::Postgres;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::types::{Cursor, Page};
use crate::auth::{ClientIp, OrgAccess};
use crate::error::ApiResult;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(list))
}

/// Appends to the organization's audit log, inside the caller's transaction.
pub async fn record<'e, E>(
  executor: E,
  access: &OrgAccess,
  ip: ClientIp,
  action: &str,
  target: impl std::fmt::Display,
  data: serde_json::Value,
) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query!(
    r#"INSERT INTO audit_log (org_id, actor_user, actor_key, action, target, data, ip)
       VALUES ($1, $2, $3, $4, $5, $6, $7::text::inet)"#,
    access.org_id,
    access.actor.user_id(),
    access.actor.key_id(),
    action,
    target.to_string(),
    data,
    ip.0.map(|ip| ip.to_string()),
  )
  .execute(executor)
  .await?;
  Ok(())
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
  pub id: Uuid,
  pub action: String,
  pub target: String,
  pub data: serde_json::Value,
  pub actor_name: Option<String>,
  pub actor_email: Option<String>,
  pub actor_key: Option<String>,
  pub ip: Option<String>,
  pub created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/audit", tag = "audit", params(("org" = String, Path), Cursor),
  responses((status = 200, body = Page<AuditEntry>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<AuditEntry>>> {
  access.require(Role::Admin)?;
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    AuditEntry,
    r#"SELECT a.id, a.action, a.target, a.data, u.name AS "actor_name?", u.email::text AS "actor_email?",
              k.name AS "actor_key?", host(a.ip) AS ip, a.created_at
       FROM audit_log a
       LEFT JOIN users u ON u.id = a.actor_user
       LEFT JOIN api_keys k ON k.id = a.actor_key
       WHERE a.org_id = $1 AND a.id < $2
       ORDER BY a.id DESC LIMIT $3"#,
    access.org_id,
    cursor.before(),
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}
