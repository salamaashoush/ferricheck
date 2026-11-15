use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::alert_routes::{self, Uses, may_list};
use crate::api::audit;
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path};
use crate::state::AppState;

const MAX_STEPS: usize = 10;
const MAX_TARGETS: usize = 10;
const MAX_DELAY_MINUTES: u32 = 1440;
const MAX_REPEAT: u8 = 9;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_policies, create_policy))
    .routes(routes!(get_policy, update_policy, delete_policy))
}

/// Who a step pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Target {
  /// One of the organization's channels.
  Channel(Uuid),
  /// Whoever is on call in one of the organization's schedules then.
  Schedule(Uuid),
  /// A member of the organization, by their user id.
  Member(Uuid),
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EscalationStep {
  /// Minutes after the step before it; the first step's, after the
  /// incident opens.
  pub delay_minutes: u32,
  pub targets: Vec<Target>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EscalationPolicy {
  pub id: Uuid,
  pub name: String,
  /// In order; acknowledging the incident stops the steps not yet reached.
  pub steps: Vec<EscalationStep>,
  /// How many times the steps start again from the first while nobody
  /// acknowledges.
  pub repeat: u8,
  /// Minutes after the last step before starting again.
  pub repeat_after_minutes: u32,
  /// Pages again from the first step when an acknowledged incident is
  /// still open this long after it was acknowledged.
  pub ack_timeout_minutes: Option<u32>,
  /// How many routes send to it.
  pub routes: i64,
  pub created_at: DateTime<Utc>,
  pub can: Vec<OrgAction>,
}

struct PolicyRow {
  id: Uuid,
  name: String,
  steps: serde_json::Value,
  repeat_count: i16,
  repeat_after_minutes: i32,
  ack_timeout_minutes: Option<i32>,
  routes: i64,
  created_at: DateTime<Utc>,
}

/// The organization's policies, or the one named, with their steps.
pub(crate) async fn fetch<'e, E>(executor: E, org: Uuid, id: Option<Uuid>) -> ApiResult<Vec<EscalationPolicy>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query_as!(
    PolicyRow,
    r#"SELECT p.id, p.name, p.created_at, p.repeat_count, p.repeat_after_minutes, p.ack_timeout_minutes,
              (SELECT count(*) FROM alert_routes r WHERE r.policy_id = p.id) AS "routes!",
              coalesce((SELECT jsonb_agg(jsonb_build_object(
                          'delayMinutes', s.delay_minutes,
                          'targets', (SELECT coalesce(jsonb_agg(jsonb_strip_nulls(jsonb_build_object(
                                        'channel', t.channel_id, 'schedule', t.schedule_id, 'member', t.user_id))
                                      ORDER BY t.ordinal), '[]')
                                      FROM escalation_targets t WHERE t.policy_id = s.policy_id AND t.position = s.position))
                          ORDER BY s.position)
                        FROM escalation_steps s WHERE s.policy_id = p.id), '[]') AS "steps!"
       FROM escalation_policies p
       WHERE p.org_id = $1 AND ($2::uuid IS NULL OR p.id = $2)
       ORDER BY lower(p.name), p.id"#,
    org,
    id,
  )
  .fetch_all(executor)
  .await?
  .into_iter()
  .map(|row| {
    Ok(EscalationPolicy {
      id: row.id,
      name: row.name,
      steps: serde_json::from_value(row.steps).map_err(anyhow::Error::from)?,
      repeat: u8::try_from(row.repeat_count).unwrap_or(0),
      repeat_after_minutes: u32::try_from(row.repeat_after_minutes).unwrap_or(30),
      ack_timeout_minutes: row.ack_timeout_minutes.and_then(|m| u32::try_from(m).ok()),
      routes: row.routes,
      created_at: row.created_at,
      can: Vec::new(),
    })
  })
  .collect()
}

fn with_rights(mut policy: EscalationPolicy, access: &OrgAccess) -> EscalationPolicy {
  policy.can = [OrgAction::AlertsEdit]
    .into_iter()
    .filter(|action| access.require(*action).is_ok())
    .collect();
  policy
}

async fn fetch_one(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<EscalationPolicy> {
  fetch(&state.db, access.org_id, Some(id))
    .await?
    .into_iter()
    .next()
    .map(|policy| with_rights(policy, access))
    .ok_or(ApiError::NotFound("escalation policy"))
}

/// List escalation policies.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/escalation-policies", tag = "alerting", params(("org" = String, Path)),
  responses((status = 200, body = Page<EscalationPolicy>)))]
async fn list_policies(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Page<EscalationPolicy>>> {
  may_list(&access)?;
  Ok(Json(Page::all(
    fetch(&state.db, access.org_id, None)
      .await?
      .into_iter()
      .map(|policy| with_rights(policy, &access))
      .collect(),
  )))
}

/// Get an escalation policy.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/escalation-policies/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = EscalationPolicy)))]
async fn get_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<EscalationPolicy>> {
  access.require(OrgAction::AlertsRead)?;
  Ok(Json(fetch_one(&state, &access, path.1).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EscalationPolicyInput {
  pub name: String,
  pub steps: Vec<EscalationStep>,
  /// 0 to 9; none unless given.
  #[serde(default)]
  pub repeat: u8,
  /// 1 to 1440; 30 unless given.
  pub repeat_after_minutes: Option<u32>,
  /// 30 to 4320, or none.
  pub ack_timeout_minutes: Option<u32>,
}

struct Valid {
  name: String,
  steps: Vec<EscalationStep>,
  repeat: i16,
  repeat_after: i32,
  ack_timeout: Option<i32>,
}

/// The policy once every step names only the organization's channels and
/// its numbers are in range.
async fn validate(state: &AppState, org: Uuid, input: EscalationPolicyInput) -> ApiResult<Valid> {
  let name = required("name", &input.name, 80)?;
  if input.steps.is_empty() || input.steps.len() > MAX_STEPS {
    return Err(ApiError::invalid("steps", format!("between 1 and {MAX_STEPS} steps")));
  }
  let mut steps = input.steps;
  for (index, step) in steps.iter_mut().enumerate() {
    if step.delay_minutes > MAX_DELAY_MINUTES {
      return Err(ApiError::invalid(
        format!("steps.{index}.delayMinutes"),
        "a step waits at most a day",
      ));
    }
    let mut seen = std::collections::HashSet::new();
    step.targets.retain(|target| seen.insert(*target));
    if step.targets.is_empty() || step.targets.len() > MAX_TARGETS {
      return Err(ApiError::invalid(
        format!("steps.{index}.targets"),
        format!("between 1 and {MAX_TARGETS} to page"),
      ));
    }
    let ids = |pick: fn(&Target) -> Option<Uuid>| step.targets.iter().filter_map(pick).collect::<Vec<Uuid>>();
    let channels = ids(|t| if let Target::Channel(id) = t { Some(*id) } else { None });
    let schedules = ids(|t| if let Target::Schedule(id) = t { Some(*id) } else { None });
    let members = ids(|t| if let Target::Member(id) = t { Some(*id) } else { None });
    let known = sqlx::query!(
      r#"SELECT (SELECT count(*) FROM alert_channels WHERE id = ANY($1) AND org_id = $4 AND deleted_at IS NULL) AS "channels!",
                (SELECT count(*) FROM on_call_schedules WHERE id = ANY($2) AND org_id = $4 AND deleted_at IS NULL) AS "schedules!",
                (SELECT count(*) FROM memberships WHERE user_id = ANY($3) AND org_id = $4) AS "members!""#,
      &channels,
      &schedules,
      &members,
      org,
    )
    .fetch_one(&state.db)
    .await?;
    let field = format!("steps.{index}.targets");
    if usize::try_from(known.channels).unwrap_or(0) != channels.len() {
      return Err(ApiError::invalid(field, "unknown channel"));
    }
    if usize::try_from(known.schedules).unwrap_or(0) != schedules.len() {
      return Err(ApiError::invalid(field, "unknown schedule"));
    }
    if usize::try_from(known.members).unwrap_or(0) != members.len() {
      return Err(ApiError::invalid(field, "not a member of the organization"));
    }
  }
  if input.repeat > MAX_REPEAT {
    return Err(ApiError::invalid("repeat", format!("at most {MAX_REPEAT} times")));
  }
  let repeat_after = input.repeat_after_minutes.unwrap_or(30);
  if !(1..=MAX_DELAY_MINUTES).contains(&repeat_after) {
    return Err(ApiError::invalid("repeatAfterMinutes", "between 1 and 1440 minutes"));
  }
  if let Some(minutes) = input.ack_timeout_minutes
    && !(30..=4320).contains(&minutes)
  {
    return Err(ApiError::invalid("ackTimeoutMinutes", "between 30 minutes and 3 days"));
  }
  Ok(Valid {
    name,
    steps,
    repeat: i16::from(input.repeat),
    repeat_after: i32::try_from(repeat_after).unwrap_or(30),
    ack_timeout: input.ack_timeout_minutes.and_then(|m| i32::try_from(m).ok()),
  })
}

async fn write_steps(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  policy: Uuid,
  steps: &[EscalationStep],
) -> ApiResult<()> {
  sqlx::query!("DELETE FROM escalation_steps WHERE policy_id = $1", policy)
    .execute(&mut **tx)
    .await?;
  for (position, step) in steps.iter().enumerate() {
    let position = i16::try_from(position).unwrap_or(i16::MAX);
    sqlx::query!(
      "INSERT INTO escalation_steps (policy_id, position, delay_minutes) VALUES ($1, $2, $3)",
      policy,
      position,
      i32::try_from(step.delay_minutes).unwrap_or(i32::MAX),
    )
    .execute(&mut **tx)
    .await?;
    for (ordinal, target) in step.targets.iter().enumerate() {
      let (channel, schedule, member) = match *target {
        Target::Channel(id) => (Some(id), None, None),
        Target::Schedule(id) => (None, Some(id), None),
        Target::Member(id) => (None, None, Some(id)),
      };
      sqlx::query!(
        "INSERT INTO escalation_targets (policy_id, position, ordinal, org_id, channel_id, schedule_id, user_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        policy,
        position,
        i16::try_from(ordinal).unwrap_or(i16::MAX),
        org,
        channel,
        schedule,
        member,
      )
      .execute(&mut **tx)
      .await?;
    }
  }
  Ok(())
}

fn summary(valid: &Valid) -> serde_json::Value {
  json!({ "name": valid.name, "steps": valid.steps, "repeat": valid.repeat,
          "repeatAfterMinutes": valid.repeat_after, "ackTimeoutMinutes": valid.ack_timeout })
}

/// Create an escalation policy.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/escalation-policies", tag = "alerting", params(("org" = String, Path)),
  request_body = EscalationPolicyInput, responses((status = 201, body = EscalationPolicy)))]
async fn create_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<EscalationPolicyInput>,
) -> ApiResult<(StatusCode, Json<EscalationPolicy>)> {
  access.require(OrgAction::AlertsEdit)?;
  let valid = validate(&state, access.org_id, input).await?;
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO escalation_policies (org_id, name, repeat_count, repeat_after_minutes, ack_timeout_minutes)
     VALUES ($1, $2, $3, $4, $5) RETURNING id",
    access.org_id,
    valid.name,
    valid.repeat,
    valid.repeat_after,
    valid.ack_timeout,
  )
  .fetch_one(&mut *tx)
  .await?;
  write_steps(&mut tx, access.org_id, id, &valid.steps).await?;
  audit::record(&mut *tx, &access, "escalation_policy.created", id, summary(&valid)).await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "policyId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(fetch_one(&state, &access, id).await?)))
}

/// Replace an escalation policy.
///
/// Replaces the policy. Open incidents keep paging by the policy as it was
/// when they opened.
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
  let valid = validate(&state, access.org_id, input).await?;
  let mut tx = state.db.begin().await?;
  let updated = sqlx::query!(
    "UPDATE escalation_policies SET name = $3, repeat_count = $4, repeat_after_minutes = $5, ack_timeout_minutes = $6
     WHERE id = $1 AND org_id = $2",
    id,
    access.org_id,
    valid.name,
    valid.repeat,
    valid.repeat_after,
    valid.ack_timeout,
  )
  .execute(&mut *tx)
  .await?;
  if updated.rows_affected() == 0 {
    return Err(ApiError::NotFound("escalation policy"));
  }
  write_steps(&mut tx, access.org_id, id, &valid.steps).await?;
  audit::record(&mut *tx, &access, "escalation_policy.updated", id, summary(&valid)).await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "policyId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(fetch_one(&state, &access, id).await?))
}

/// Delete an escalation policy.
///
/// Refused while a route sends to the policy. Open incidents it is paging
/// carry on by their copy of it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/escalation-policies/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete_policy(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::AlertsEdit)?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "SELECT name FROM escalation_policies WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("escalation policy"))?;
  let routes = alert_routes::using(&mut tx, access.org_id, Uses::Policy(id)).await?;
  if !routes.is_empty() {
    return Err(ApiError::Conflict(format!(
      "{name} is used by {}; send {} elsewhere first",
      alert_routes::listed(&routes),
      if routes.len() == 1 { "it" } else { "them" },
    )));
  }
  sqlx::query!("DELETE FROM escalation_policies WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "escalation_policy.deleted",
    id,
    json!({ "name": name }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    None,
    EventKind::AlertingUpdated,
    json!({ "policyId": id }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
