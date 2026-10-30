use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::required;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_STEPS: usize = 10;
const MAX_CHANNELS: usize = 10;
const MAX_DELAY_MINUTES: u32 = 1440;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_policies, create_policy))
    .routes(routes!(get_policy, update_policy, delete_policy))
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EscalationStep {
  /// Minutes after the incident opens; never less than the step before.
  pub delay_minutes: u32,
  pub channel_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EscalationPolicy {
  pub id: Uuid,
  pub name: String,
  /// In order; acknowledging the incident stops the steps not yet reached.
  pub steps: Vec<EscalationStep>,
  pub created_at: DateTime<Utc>,
}

struct PolicyRow {
  id: Uuid,
  name: String,
  steps: serde_json::Value,
  created_at: DateTime<Utc>,
}

impl TryFrom<PolicyRow> for EscalationPolicy {
  type Error = ApiError;

  fn try_from(row: PolicyRow) -> ApiResult<Self> {
    Ok(Self {
      id: row.id,
      name: row.name,
      steps: serde_json::from_value(row.steps).map_err(anyhow::Error::from)?,
      created_at: row.created_at,
    })
  }
}

async fn fetch(state: &AppState, org: Uuid, id: Option<Uuid>) -> ApiResult<Vec<EscalationPolicy>> {
  sqlx::query_as!(
    PolicyRow,
    r#"SELECT p.id, p.name, p.created_at,
              coalesce((SELECT jsonb_agg(jsonb_build_object('delayMinutes', s.delay_minutes, 'channelIds', s.channel_ids)
                                         ORDER BY s.position)
                        FROM escalation_steps s WHERE s.policy_id = p.id), '[]') AS "steps!"
       FROM escalation_policies p
       WHERE p.org_id = $1 AND ($2::uuid IS NULL OR p.id = $2)
       ORDER BY p.name, p.id"#,
    org,
    id,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(EscalationPolicy::try_from)
  .collect()
}

async fn fetch_one(state: &AppState, org: Uuid, id: Uuid) -> ApiResult<EscalationPolicy> {
  fetch(state, org, Some(id))
    .await?
    .into_iter()
    .next()
    .ok_or(ApiError::NotFound("escalation policy"))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/escalation-policies", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Vec<EscalationPolicy>)))]
async fn list_policies(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<EscalationPolicy>>> {
  Ok(Json(fetch(&state, access.org_id, None).await?))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/escalation-policies/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = EscalationPolicy)))]
async fn get_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<EscalationPolicy>> {
  let (_, id) = path;
  Ok(Json(fetch_one(&state, access.org_id, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EscalationPolicyInput {
  pub name: String,
  pub steps: Vec<EscalationStep>,
}

/// The policy's name and steps, once every step is in order and names only
/// the organization's channels.
async fn validate(
  state: &AppState,
  org: Uuid,
  input: EscalationPolicyInput,
) -> ApiResult<(String, Vec<EscalationStep>)> {
  let name = required("name", &input.name, 80)?;
  if input.steps.is_empty() || input.steps.len() > MAX_STEPS {
    return Err(ApiError::invalid("steps", format!("between 1 and {MAX_STEPS} steps")));
  }
  let mut steps = input.steps;
  let mut previous = 0;
  for (index, step) in steps.iter_mut().enumerate() {
    if step.delay_minutes > MAX_DELAY_MINUTES {
      return Err(ApiError::invalid(
        format!("steps.{index}.delayMinutes"),
        "a step waits at most a day",
      ));
    }
    if step.delay_minutes < previous {
      return Err(ApiError::invalid(
        format!("steps.{index}.delayMinutes"),
        "a step cannot come before the one above it",
      ));
    }
    previous = step.delay_minutes;
    step.channel_ids.sort_unstable();
    step.channel_ids.dedup();
    if step.channel_ids.is_empty() || step.channel_ids.len() > MAX_CHANNELS {
      return Err(ApiError::invalid(
        format!("steps.{index}.channelIds"),
        format!("between 1 and {MAX_CHANNELS} channels"),
      ));
    }
    let owned = sqlx::query_scalar!(
      r#"SELECT count(*) AS "n!" FROM alert_channels WHERE id = ANY($1) AND org_id = $2"#,
      &step.channel_ids,
      org,
    )
    .fetch_one(&state.db)
    .await?;
    if usize::try_from(owned).unwrap_or(0) != step.channel_ids.len() {
      return Err(ApiError::invalid(
        format!("steps.{index}.channelIds"),
        "unknown channel",
      ));
    }
  }
  Ok((name, steps))
}

async fn write_steps(tx: &mut Transaction<'_, Postgres>, policy: Uuid, steps: &[EscalationStep]) -> ApiResult<()> {
  sqlx::query!("DELETE FROM escalation_steps WHERE policy_id = $1", policy)
    .execute(&mut **tx)
    .await?;
  for (position, step) in steps.iter().enumerate() {
    sqlx::query!(
      "INSERT INTO escalation_steps (policy_id, position, delay_minutes, channel_ids) VALUES ($1, $2, $3, $4)",
      policy,
      i16::try_from(position).unwrap_or(i16::MAX),
      i32::try_from(step.delay_minutes).unwrap_or(i32::MAX),
      &step.channel_ids,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/escalation-policies", tag = "alerting", params(("org" = String, Path)),
  request_body = EscalationPolicyInput, responses((status = 201, body = EscalationPolicy)))]
async fn create_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<EscalationPolicyInput>,
) -> ApiResult<(StatusCode, Json<EscalationPolicy>)> {
  access.require(OrgAction::AlertsEdit)?;
  let (name, steps) = validate(&state, access.org_id, input).await?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO escalation_policies (org_id, name) VALUES ($1, $2) RETURNING id",
    access.org_id,
    name,
  )
  .fetch_one(&mut *tx)
  .await?;
  write_steps(&mut tx, id, &steps).await?;
  audit::record(
    &mut *tx,
    &access,
    "escalation_policy.created",
    id,
    json!({ "name": name }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(fetch_one(&state, access.org_id, id).await?)))
}

/// Replaces the policy's name and steps. Open incidents carry on from the
/// step they reached.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/escalation-policies/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = EscalationPolicyInput,
  responses((status = 200, body = EscalationPolicy)))]
async fn update_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<EscalationPolicyInput>,
) -> ApiResult<Json<EscalationPolicy>> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let (name, steps) = validate(&state, access.org_id, input).await?;
  let mut tx = state.db.begin().await?;
  let updated = sqlx::query!(
    "UPDATE escalation_policies SET name = $3 WHERE id = $1 AND org_id = $2",
    id,
    access.org_id,
    name,
  )
  .execute(&mut *tx)
  .await?;
  if updated.rows_affected() == 0 {
    return Err(ApiError::NotFound("escalation policy"));
  }
  write_steps(&mut tx, id, &steps).await?;
  audit::record(
    &mut *tx,
    &access,
    "escalation_policy.updated",
    id,
    json!({ "name": name }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(fetch_one(&state, access.org_id, id).await?))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/escalation-policies/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM escalation_policies WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("escalation policy"));
  }
  audit::record(&mut *tx, &access, "escalation_policy.deleted", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
