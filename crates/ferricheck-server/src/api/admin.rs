//! Operating the install: every organization at a glance, and plans set by
//! hand (Enterprise is sold outside Stripe). Staff only; the first account
//! on an install is staff.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::{Actor, Auth};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(organizations))
    .routes(routes!(set_plan))
}

fn staff(auth: &Auth) -> ApiResult<Uuid> {
  match auth.0 {
    Actor::User {
      user_id,
      is_staff: true,
      ..
    } => Ok(user_id),
    _ => Err(ApiError::Forbidden("staff only")),
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrgRow {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub plan: String,
  pub billing_status: Option<String>,
  pub members: i64,
  pub checks: i64,
  pub runs_30d: i64,
  pub created_at: DateTime<Utc>,
}

/// List every organization.
#[utoipa::path(get, path = "/api/v1/admin/organizations", tag = "organizations",
  responses((status = 200, body = Vec<OrgRow>)))]
async fn organizations(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<OrgRow>>> {
  staff(&auth)?;
  let rows = sqlx::query_as!(
    OrgRow,
    r#"SELECT o.id, o.slug, o.name, o.plan, o.billing_status, o.created_at,
              (SELECT count(*) FROM memberships m WHERE m.org_id = o.id) AS "members!",
              (SELECT count(*) FROM checks c WHERE c.org_id = o.id) AS "checks!",
              (SELECT coalesce(sum(api_runs + browser_runs), 0)::bigint FROM usage_daily u
                WHERE u.org_id = o.id AND u.day >= current_date - 30) AS "runs_30d!"
       FROM organizations o ORDER BY o.created_at DESC"#
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(rows))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PlanInput {
  /// `free`, `team` or `enterprise`.
  pub plan: String,
}

/// Set an organization's plan.
#[utoipa::path(put, path = "/api/v1/admin/organizations/{id}/plan", tag = "organizations",
  params(("id" = Uuid, Path)), request_body = PlanInput, responses((status = 204)))]
async fn set_plan(
  State(state): State<AppState>,
  auth: Auth,
  client: crate::auth::Client,
  Path(id): Path<Uuid>,
  Json(input): Json<PlanInput>,
) -> ApiResult<StatusCode> {
  let actor = staff(&auth)?;
  if !matches!(input.plan.as_str(), "free" | "team" | "enterprise") {
    return Err(ApiError::Unprocessable(
      "plans are free, team and enterprise".to_owned(),
    ));
  }
  let mut tx = state.db.begin().await?;
  let previous = sqlx::query_scalar!(
    "UPDATE organizations o SET plan = $2 FROM organizations old WHERE o.id = $1 AND old.id = o.id RETURNING old.plan",
    id,
    input.plan
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  crate::api::audit::write(
    &mut *tx,
    crate::api::audit::Scope::Org(id),
    crate::api::auth::person(actor, "session", &client),
    "billing.changed",
    &input.plan,
    json!({ "from": previous, "by": "staff" }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
