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

use crate::api::types::Page;
use crate::auth::{Actor, Auth};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::plans::Plan;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(organizations))
    .routes(routes!(set_plan))
    .routes(routes!(retry_reports))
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
  /// The plan was assigned by staff rather than bought.
  pub assigned: bool,
  pub billing_status: Option<String>,
  pub members: i64,
  pub checks: i64,
  pub runs_30d: i64,
  pub created_at: DateTime<Utc>,
}

/// List every organization.
#[utoipa::path(get, path = "/api/v1/admin/organizations", tag = "organizations",
  params(crate::api::types::Cursor), responses((status = 200, body = Page<OrgRow>)))]
async fn organizations(
  State(state): State<AppState>,
  auth: Auth,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<OrgRow>>> {
  staff(&auth)?;
  let rows = sqlx::query_as!(
    OrgRow,
    r#"SELECT o.id, o.slug, o.name, o.plan, o.assigned_plan IS NOT NULL AS "assigned!", o.billing_status,
              o.created_at,
              (SELECT count(*) FROM memberships m WHERE m.org_id = o.id) AS "members!",
              (SELECT count(*) FROM checks c WHERE c.org_id = o.id) AS "checks!",
              (SELECT coalesce(sum(u.jobs), 0)::bigint FROM usage_hourly u
                WHERE u.org_id = o.id AND u.kind = 'run' AND u.hour >= now() - interval '30 days') AS "runs_30d!"
       FROM organizations o ORDER BY o.created_at DESC"#
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::after(rows, &cursor, |item| item.id)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PlanInput {
  /// The plan to assign, whatever a subscription says; `free` assigns
  /// none, so the plan follows the organization's subscription again.
  pub plan: Plan,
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
  let assigned = (input.plan != Plan::Free).then(|| input.plan.as_str());
  let mut tx = state.db.begin().await?;
  let changed = sqlx::query!(
    "UPDATE organizations o SET assigned_plan = $2 FROM organizations old
     WHERE o.id = $1 AND old.id = o.id RETURNING old.plan AS previous, o.plan",
    id,
    assigned,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("organization"))?;
  crate::api::audit::write(
    &mut *tx,
    crate::api::audit::Scope::Org(id),
    crate::api::auth::person(actor, "session", &client),
    "billing.changed",
    &changed.plan,
    json!({ "from": changed.previous, "assigned": assigned, "by": "staff" }),
  )
  .await?;
  crate::events::publish(
    &mut *tx,
    id,
    None,
    crate::events::EventKind::BillingUpdated,
    json!({ "plan": changed.plan }),
  )
  .await?;
  tx.commit().await?;
  crate::billing::meter::recompute(&state, id).await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Requeued {
  /// Reports set pending again.
  pub reports: i64,
}

/// Send refused usage reports again.
///
/// Sets every usage report Stripe refused pending again, once what it
/// named (a deleted customer, an inactive meter) is fixed, and every
/// cancellation of a deleted organization's subscription it refused.
#[utoipa::path(post, path = "/api/v1/admin/billing/reports/retry", tag = "organizations",
  responses((status = 200, body = Requeued)))]
async fn retry_reports(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Requeued>> {
  staff(&auth)?;
  let reports = sqlx::query!(
    "UPDATE billing_usage_reports SET status = 'pending', next_attempt_at = now(), attempts = 0
     WHERE status = 'rejected'"
  )
  .execute(&state.db)
  .await?
  .rows_affected();
  sqlx::query!(
    "UPDATE billing_cancellations SET status = 'pending', next_attempt_at = now(), attempts = 0
     WHERE status = 'rejected'"
  )
  .execute(&state.db)
  .await?;
  Ok(Json(Requeued {
    reports: i64::try_from(reports).unwrap_or(i64::MAX),
  }))
}
