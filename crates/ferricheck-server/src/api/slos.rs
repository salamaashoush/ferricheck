//! Service Level Objectives (SLOs): persisted availability and latency-budget
//! objectives with Google SRE multi-window multi-burn-rate status evaluation.

use std::collections::HashSet;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::slo::{BurnRateRule, SliKind, SloDefinition, SloEvaluation};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{Page, required};
use crate::auth::ProjectAccess;
use crate::engine::slos::{SloAlertState, SloRow, evaluate_project_slo};
use crate::error::{ApiError, ApiResult};
use crate::events::{EventKind, publish};
use crate::extract::{Json, Path};
use crate::state::AppState;

const MAX_NAME_LEN: usize = 128;
const MAX_DESCRIPTION_LEN: usize = 1_000;
const MAX_WINDOW_DAYS: u16 = 90;
const DEFAULT_WINDOW_DAYS: u16 = 28;
const DEFAULT_MIN_RUNS_FOR_ALERT: u32 = 20;
const MAX_BURN_RATE_RULES: usize = 20;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_slos, create_slo))
    .routes(routes!(get_slo, update_slo, delete_slo))
    .routes(routes!(get_slo_status))
}

const fn default_sli_kind() -> SloSliKind {
  SloSliKind::Availability
}

const fn default_window_days() -> u16 {
  DEFAULT_WINDOW_DAYS
}

const fn default_min_runs_for_alert() -> u32 {
  DEFAULT_MIN_RUNS_FOR_ALERT
}

const fn default_enabled() -> bool {
  true
}

/// How judged check runs are classified as good or bad for an SLO.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SloSliKind {
  /// A run is bad when its status is `failed` or `error`.
  #[default]
  Availability,
  /// A run is bad when it fails or its duration exceeds `latencyThresholdMs`.
  LatencyBudget,
}

impl SloSliKind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Availability => "availability",
      Self::LatencyBudget => "latency_budget",
    }
  }

  fn parse(text: &str) -> Self {
    match text {
      "latency_budget" => Self::LatencyBudget,
      _ => Self::Availability,
    }
  }
}

/// A persisted Service Level Objective belonging to a project.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Slo {
  pub id: Uuid,
  pub project_id: Uuid,
  pub name: String,
  pub description: String,
  /// Checks covered by this SLO; an empty list covers all checks in the project.
  pub check_ids: Vec<Uuid>,
  pub sli_kind: SloSliKind,
  /// Required when `sliKind` is `latency_budget`; `null` for `availability`.
  pub latency_threshold_ms: Option<u32>,
  /// Target attainment percentage strictly between `0` and `100` (e.g. `99.9`).
  pub target_pct: f64,
  /// Rolling compliance window in days (`1` to `90`).
  pub window_days: u16,
  pub burn_rate_rules: Vec<BurnRateRule>,
  pub min_runs_for_alert: u32,
  pub enabled: bool,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

impl From<SloRow> for Slo {
  fn from(row: SloRow) -> Self {
    let sli_kind = SloSliKind::parse(&row.sli_kind);
    let burn_rate_rules = row.parse_burn_rate_rules();
    let latency_threshold_ms = row.latency_threshold_ms.and_then(|ms| u32::try_from(ms).ok());
    Self {
      id: row.id,
      project_id: row.project_id,
      name: row.name,
      description: row.description,
      check_ids: row.check_ids,
      sli_kind,
      latency_threshold_ms,
      target_pct: row.target_pct,
      window_days: u16::try_from(row.window_days.clamp(1, i32::from(MAX_WINDOW_DAYS))).unwrap_or(DEFAULT_WINDOW_DAYS),
      burn_rate_rules,
      min_runs_for_alert: u32::try_from(row.min_runs_for_alert.max(1)).unwrap_or(DEFAULT_MIN_RUNS_FOR_ALERT),
      enabled: row.enabled,
      created_at: row.created_at,
      updated_at: row.updated_at,
    }
  }
}

/// Live multi-window multi-burn-rate evaluation of an SLO alongside its
/// persisted per-rule alert states.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SloStatus {
  pub slo: Slo,
  pub evaluated_at: DateTime<Utc>,
  pub evaluation: SloEvaluation,
  pub alert_states: Vec<SloAlertState>,
}

/// Input payload for creating a project SLO.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateSloInput {
  pub name: String,
  #[serde(default)]
  pub description: String,
  #[serde(default)]
  /// Checks covered by this SLO; an empty list covers all checks in the project.
  pub check_ids: Vec<Uuid>,
  #[serde(default = "default_sli_kind")]
  pub sli_kind: SloSliKind,
  #[serde(default)]
  pub latency_threshold_ms: Option<u32>,
  pub target_pct: f64,
  #[serde(default = "default_window_days")]
  pub window_days: u16,
  /// Defaults to the Google SRE multi-window multi-burn-rate rules when omitted or empty.
  #[serde(default)]
  pub burn_rate_rules: Vec<BurnRateRule>,
  #[serde(default = "default_min_runs_for_alert")]
  pub min_runs_for_alert: u32,
  #[serde(default = "default_enabled")]
  pub enabled: bool,
}

/// Partial update payload for an existing project SLO.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSloInput {
  #[serde(default)]
  pub name: Option<String>,
  #[serde(default)]
  pub description: Option<String>,
  #[serde(default)]
  pub check_ids: Option<Vec<Uuid>>,
  #[serde(default)]
  pub sli_kind: Option<SloSliKind>,
  #[serde(default)]
  pub latency_threshold_ms: Option<u32>,
  #[serde(default)]
  pub target_pct: Option<f64>,
  #[serde(default)]
  pub window_days: Option<u16>,
  #[serde(default)]
  pub burn_rate_rules: Option<Vec<BurnRateRule>>,
  #[serde(default)]
  pub min_runs_for_alert: Option<u32>,
  #[serde(default)]
  pub enabled: Option<bool>,
}

struct ValidSlo {
  name: String,
  description: String,
  check_ids: Vec<Uuid>,
  sli_kind: SloSliKind,
  latency_threshold_ms: Option<i32>,
  target_pct: f64,
  window_days: i32,
  burn_rate_rules: serde_json::Value,
  min_runs_for_alert: i32,
  enabled: bool,
}

struct CandidateSlo {
  name: String,
  description: String,
  check_ids: Vec<Uuid>,
  sli_kind: SloSliKind,
  latency_threshold_ms: Option<u32>,
  target_pct: f64,
  window_days: u16,
  burn_rate_rules: Vec<BurnRateRule>,
  min_runs_for_alert: u32,
  enabled: bool,
}

fn normalize_burn_rate_rules(rules: Vec<BurnRateRule>) -> ApiResult<Vec<BurnRateRule>> {
  if rules.len() > MAX_BURN_RATE_RULES {
    return Err(ApiError::invalid(
      "burnRateRules",
      format!("at most {MAX_BURN_RATE_RULES} burn-rate rules are allowed"),
    ));
  }
  let mut normalized = Vec::with_capacity(rules.len());
  let mut seen_names = HashSet::with_capacity(rules.len());
  for (idx, mut rule) in rules.into_iter().enumerate() {
    let trimmed = rule.name.trim().to_owned();
    if !seen_names.insert(trimmed.clone()) {
      return Err(ApiError::invalid(
        format!("burnRateRules[{idx}].name"),
        format!("duplicate rule name \"{trimmed}\""),
      ));
    }
    rule.name = trimmed;
    normalized.push(rule);
  }
  Ok(normalized)
}

async fn validate_project_checks(state: &AppState, project_id: Uuid, raw_ids: Vec<Uuid>) -> ApiResult<Vec<Uuid>> {
  let mut check_ids = Vec::with_capacity(raw_ids.len());
  let mut seen = HashSet::with_capacity(raw_ids.len());
  for id in raw_ids {
    if seen.insert(id) {
      check_ids.push(id);
    }
  }
  if !check_ids.is_empty() {
    let found = sqlx::query_scalar!(
      r#"SELECT count(*) AS "n!" FROM checks WHERE id = ANY($1) AND project_id = $2"#,
      &check_ids,
      project_id,
    )
    .fetch_one(&state.db)
    .await?;
    if usize::try_from(found).unwrap_or(0) != check_ids.len() {
      return Err(ApiError::invalid("checkIds", "unknown check in this project"));
    }
  }
  Ok(check_ids)
}

async fn validate_slo(state: &AppState, project_id: Uuid, candidate: CandidateSlo) -> ApiResult<ValidSlo> {
  let name = required("name", &candidate.name, MAX_NAME_LEN)?;
  let description = candidate.description.trim().to_owned();
  if description.chars().count() > MAX_DESCRIPTION_LEN {
    return Err(ApiError::invalid(
      "description",
      format!("description must be at most {MAX_DESCRIPTION_LEN} characters"),
    ));
  }
  if !candidate.target_pct.is_finite() || candidate.target_pct <= 0.0 || candidate.target_pct >= 100.0 {
    return Err(ApiError::invalid(
      "targetPct",
      "target must be strictly between 0 and 100",
    ));
  }
  if candidate.window_days == 0 || candidate.window_days > MAX_WINDOW_DAYS {
    return Err(ApiError::invalid(
      "windowDays",
      format!("window must be between 1 and {MAX_WINDOW_DAYS} days"),
    ));
  }
  if candidate.min_runs_for_alert == 0 {
    return Err(ApiError::invalid(
      "minRunsForAlert",
      "minimum runs for alert must be at least 1",
    ));
  }
  let min_runs_for_alert = i32::try_from(candidate.min_runs_for_alert)
    .map_err(|_| ApiError::invalid("minRunsForAlert", "minimum runs for alert is too large"))?;

  let (core_sli_kind, latency_threshold_ms) = match (candidate.sli_kind, candidate.latency_threshold_ms) {
    (SloSliKind::Availability, None) => (SliKind::Availability, None),
    (SloSliKind::Availability, Some(_)) => {
      return Err(ApiError::invalid(
        "latencyThresholdMs",
        "latency threshold is only valid when sliKind is latency_budget",
      ));
    },
    (SloSliKind::LatencyBudget, None | Some(0)) => {
      return Err(ApiError::invalid(
        "latencyThresholdMs",
        "latency threshold must be a positive integer for latency_budget SLOs",
      ));
    },
    (SloSliKind::LatencyBudget, Some(ms)) => {
      let ms_i32 =
        i32::try_from(ms).map_err(|_| ApiError::invalid("latencyThresholdMs", "latency threshold is too large"))?;
      (SliKind::LatencyBudget { threshold_ms: ms }, Some(ms_i32))
    },
  };

  let normalized_rules = normalize_burn_rate_rules(candidate.burn_rate_rules)?;
  let definition = SloDefinition {
    name: name.clone(),
    target_pct: candidate.target_pct,
    window_days: candidate.window_days,
    sli_kind: core_sli_kind,
    burn_rate_rules: normalized_rules.clone(),
    min_runs_for_alert: u64::from(candidate.min_runs_for_alert),
  };
  if let Err(err) = definition.validate() {
    return Err(ApiError::invalid(err.field, err.message));
  }

  let check_ids = validate_project_checks(state, project_id, candidate.check_ids).await?;
  let burn_rate_rules = serde_json::to_value(&normalized_rules)
    .map_err(|err| ApiError::Internal(anyhow::anyhow!("serialize burn_rate_rules: {err}")))?;

  Ok(ValidSlo {
    name,
    description,
    check_ids,
    sli_kind: candidate.sli_kind,
    latency_threshold_ms,
    target_pct: candidate.target_pct,
    window_days: i32::from(candidate.window_days),
    burn_rate_rules,
    min_runs_for_alert,
    enabled: candidate.enabled,
  })
}

/// List project SLOs.
///
/// Returns every Service Level Objective configured for the project, newest first.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/slos",
  tag = "slos",
  params(("org" = String, Path), ("project" = String, Path)),
  responses((status = 200, body = Page<Slo>))
)]
async fn list_slos(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<Slo>>> {
  let rows = sqlx::query_as!(
    SloRow,
    "SELECT id, org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
            target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled, created_at, updated_at
     FROM slos
     WHERE project_id = $1 AND org_id = $2
     ORDER BY created_at DESC, id DESC",
    access.project_id,
    access.org_id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::all(rows.into_iter().map(Slo::from).collect())))
}

/// Create a project SLO.
///
/// Creates a Service Level Objective over a set of checks in the project. When
/// `burnRateRules` is omitted or empty, Google SRE multi-window defaults are used.
#[utoipa::path(
  post,
  path = "/api/v1/orgs/{org}/projects/{project}/slos",
  tag = "slos",
  params(("org" = String, Path), ("project" = String, Path)),
  request_body = CreateSloInput,
  responses((status = 201, body = Slo))
)]
async fn create_slo(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<CreateSloInput>,
) -> ApiResult<(StatusCode, Json<Slo>)> {
  access.allow(ProjectAction::ChecksEdit)?;
  let burn_rate_rules = if input.burn_rate_rules.is_empty() {
    BurnRateRule::sre_defaults()
  } else {
    input.burn_rate_rules
  };
  let valid = validate_slo(
    &state,
    access.project_id,
    CandidateSlo {
      name: input.name,
      description: input.description,
      check_ids: input.check_ids,
      sli_kind: input.sli_kind,
      latency_threshold_ms: input.latency_threshold_ms,
      target_pct: input.target_pct,
      window_days: input.window_days,
      burn_rate_rules,
      min_runs_for_alert: input.min_runs_for_alert,
      enabled: input.enabled,
    },
  )
  .await?;

  let mut tx = state.db.begin().await?;
  if state.plans_active() {
    let plan = sqlx::query_scalar!(
      r#"SELECT coalesce(b.plan, 'free') AS "plan!"
         FROM organizations o LEFT JOIN organization_billing b ON b.org_id = o.id
         WHERE o.id = $1 FOR UPDATE OF o"#,
      access.org_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let max = state.effective_limits(&plan).max_slos;
    let held = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM slos WHERE org_id = $1"#, access.org_id)
      .fetch_one(&mut *tx)
      .await?;
    if held >= max {
      return Err(ApiError::plan_limit(format!(
        "your plan allows at most {max} SLOs; upgrade your plan or delete one first"
      )));
    }
  }
  let row = sqlx::query_as!(
    SloRow,
    "INSERT INTO slos (
       org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
       target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled
     )
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
     RETURNING id, org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
               target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled, created_at, updated_at",
    access.org_id,
    access.project_id,
    valid.name,
    valid.description,
    &valid.check_ids,
    valid.sli_kind.as_str(),
    valid.latency_threshold_ms,
    valid.target_pct,
    valid.window_days,
    valid.burn_rate_rules,
    valid.min_runs_for_alert,
    valid.enabled,
  )
  .fetch_one(&mut *tx)
  .await?;

  audit::record(
    &mut *tx,
    &access,
    "slo.created",
    &row.name,
    json!({ "sloId": row.id, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AlertingUpdated,
    json!({ "sloId": row.id }),
  )
  .await?;
  tx.commit().await?;

  Ok((StatusCode::CREATED, Json(Slo::from(row))))
}

/// Get a project SLO.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/slos/{slo}",
  tag = "slos",
  params(("org" = String, Path), ("project" = String, Path), ("slo" = Uuid, Path)),
  responses((status = 200, body = Slo))
)]
async fn get_slo(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Slo>> {
  let (_, _, slo_id) = path;
  let row = sqlx::query_as!(
    SloRow,
    "SELECT id, org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
            target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled, created_at, updated_at
     FROM slos
     WHERE id = $1 AND project_id = $2 AND org_id = $3",
    slo_id,
    access.project_id,
    access.org_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("slo"))?;

  Ok(Json(Slo::from(row)))
}

/// Update a project SLO.
#[utoipa::path(
  patch,
  path = "/api/v1/orgs/{org}/projects/{project}/slos/{slo}",
  tag = "slos",
  params(("org" = String, Path), ("project" = String, Path), ("slo" = Uuid, Path)),
  request_body = UpdateSloInput,
  responses((status = 200, body = Slo))
)]
async fn update_slo(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<UpdateSloInput>,
) -> ApiResult<Json<Slo>> {
  let (_, _, slo_id) = path;
  access.allow(ProjectAction::ChecksEdit)?;

  let mut tx = state.db.begin().await?;
  let existing = sqlx::query_as!(
    SloRow,
    "SELECT id, org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
            target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled, created_at, updated_at
     FROM slos
     WHERE id = $1 AND project_id = $2 AND org_id = $3
     FOR UPDATE",
    slo_id,
    access.project_id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("slo"))?;

  let existing_sli_kind = SloSliKind::parse(&existing.sli_kind);
  let existing_latency = existing.latency_threshold_ms.and_then(|ms| u32::try_from(ms).ok());
  let existing_rules = existing.parse_burn_rate_rules();
  let next_sli_kind = input.sli_kind.unwrap_or(existing_sli_kind);
  let next_latency = match next_sli_kind {
    // Switching to availability clears any previously stored latency threshold unless caller explicitly passed one.
    SloSliKind::Availability => input.latency_threshold_ms,
    SloSliKind::LatencyBudget => input.latency_threshold_ms.or(existing_latency),
  };

  let valid = validate_slo(
    &state,
    access.project_id,
    CandidateSlo {
      name: input.name.unwrap_or(existing.name),
      description: input.description.unwrap_or(existing.description),
      check_ids: input.check_ids.unwrap_or(existing.check_ids),
      sli_kind: next_sli_kind,
      latency_threshold_ms: next_latency,
      target_pct: input.target_pct.unwrap_or(existing.target_pct),
      window_days: input.window_days.unwrap_or_else(|| {
        u16::try_from(existing.window_days.clamp(1, i32::from(MAX_WINDOW_DAYS))).unwrap_or(DEFAULT_WINDOW_DAYS)
      }),
      burn_rate_rules: input.burn_rate_rules.unwrap_or(existing_rules),
      min_runs_for_alert: input
        .min_runs_for_alert
        .unwrap_or_else(|| u32::try_from(existing.min_runs_for_alert.max(1)).unwrap_or(DEFAULT_MIN_RUNS_FOR_ALERT)),
      enabled: input.enabled.unwrap_or(existing.enabled),
    },
  )
  .await?;

  let row = sqlx::query_as!(
    SloRow,
    "UPDATE slos
     SET name = $4,
         description = $5,
         check_ids = $6,
         sli_kind = $7,
         latency_threshold_ms = $8,
         target_pct = $9,
         window_days = $10,
         burn_rate_rules = $11,
         min_runs_for_alert = $12,
         enabled = $13,
         updated_at = now()
     WHERE id = $1 AND project_id = $2 AND org_id = $3
     RETURNING id, org_id, project_id, name, description, check_ids, sli_kind, latency_threshold_ms,
               target_pct, window_days, burn_rate_rules, min_runs_for_alert, enabled, created_at, updated_at",
    slo_id,
    access.project_id,
    access.org_id,
    valid.name,
    valid.description,
    &valid.check_ids,
    valid.sli_kind.as_str(),
    valid.latency_threshold_ms,
    valid.target_pct,
    valid.window_days,
    valid.burn_rate_rules,
    valid.min_runs_for_alert,
    valid.enabled,
  )
  .fetch_one(&mut *tx)
  .await?;

  audit::record(
    &mut *tx,
    &access,
    "slo.updated",
    &row.name,
    json!({ "sloId": row.id, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AlertingUpdated,
    json!({ "sloId": row.id }),
  )
  .await?;
  tx.commit().await?;

  Ok(Json(Slo::from(row)))
}

/// Delete a project SLO.
#[utoipa::path(
  delete,
  path = "/api/v1/orgs/{org}/projects/{project}/slos/{slo}",
  tag = "slos",
  params(("org" = String, Path), ("project" = String, Path), ("slo" = Uuid, Path)),
  responses((status = 204))
)]
async fn delete_slo(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, slo_id) = path;
  access.allow(ProjectAction::ChecksEdit)?;

  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "DELETE FROM slos WHERE id = $1 AND project_id = $2 AND org_id = $3 RETURNING name",
    slo_id,
    access.project_id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("slo"))?;

  audit::record(
    &mut *tx,
    &access,
    "slo.deleted",
    &name,
    json!({ "sloId": slo_id, "projectId": access.project_id }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::AlertingUpdated,
    json!({ "sloId": slo_id }),
  )
  .await?;
  tx.commit().await?;

  Ok(StatusCode::NO_CONTENT)
}

/// Evaluate live status of a project SLO.
///
/// Computes rolling attainment, remaining error budget, exhaustion ETA, and
/// multi-window burn-rate verdicts across hourly rollups and recent runs,
/// alongside the persisted burn-rate alert states.
#[utoipa::path(
  get,
  path = "/api/v1/orgs/{org}/projects/{project}/slos/{slo}/status",
  tag = "slos",
  params(("org" = String, Path), ("project" = String, Path), ("slo" = Uuid, Path)),
  responses((status = 200, body = SloStatus))
)]
async fn get_slo_status(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<SloStatus>> {
  let (_, _, slo_id) = path;
  let now = Utc::now();
  let Some((row, evaluation, alert_states)) = evaluate_project_slo(&state.db, access.project_id, slo_id, now).await?
  else {
    return Err(ApiError::NotFound("slo"));
  };
  if row.org_id != access.org_id {
    return Err(ApiError::NotFound("slo"));
  }
  Ok(Json(SloStatus {
    slo: Slo::from(row),
    evaluated_at: now,
    evaluation,
    alert_states,
  }))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn openapi_routes_are_well_formed() {
    let doc = serde_json::to_value(router().into_openapi()).unwrap();
    let paths = doc["paths"].as_object().unwrap();
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/slos"));
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/slos/{slo}"));
    assert!(paths.contains_key("/api/v1/orgs/{org}/projects/{project}/slos/{slo}/status"));

    let schemas = doc["components"]["schemas"].as_object().unwrap();
    let text = doc.to_string();
    for (at, _) in text.match_indices("#/components/schemas/") {
      let name: String = text[at + 21..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
      assert!(schemas.contains_key(&name), "dangling $ref to {name}");
    }
  }

  #[test]
  fn duplicate_burn_rate_rule_names_are_rejected() {
    let mut rules = BurnRateRule::sre_defaults();
    let first_name = rules[0].name.clone();
    rules[1].name = first_name;
    assert!(normalize_burn_rate_rules(rules).is_err());
    assert!(normalize_burn_rate_rules(BurnRateRule::sre_defaults()).is_ok());
  }
}
