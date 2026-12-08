//! Changing checks without resending them whole: partial updates, bulk
//! actions over many checks, copies, and the history every save leaves.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::{CheckConfig, CheckKind, RetryBackoff, RunPolicy, RunStrategy, Severity};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::checks::{
  Check, CheckInput, FirstRun, Scheduled, hold_schedules, load, store, sync_schedules, validate,
};
use crate::api::locations::Patch;
use crate::api::types::Page;
use crate::api::{audit, confirm};
use crate::auth::{OrgAccess, ProjectAccess};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::events::EventKind;
use crate::events::{publish, wake_location};
use crate::extract::{Json, Path};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(patch))
    .routes(routes!(duplicate))
    .routes(routes!(bulk))
    .routes(routes!(versions))
}

/// Keeps the check's definition as it now stands under its version number,
/// and returns what changed since the version before it, for the audit log.
/// Callers run it in the transaction that saved the change.
pub(crate) async fn record_version(
  tx: &mut Transaction<'_, Postgres>,
  check: Uuid,
  access: &OrgAccess,
) -> sqlx::Result<serde_json::Value> {
  let row = sqlx::query!(
    r#"WITH saved AS (
         INSERT INTO check_versions (check_id, version, definition, actor_user, actor_key)
         SELECT c.id, c.version, check_definition(c), $2, $3 FROM checks c WHERE c.id = $1
         ON CONFLICT (check_id, version) DO NOTHING
         RETURNING definition
       )
       SELECT (SELECT definition FROM saved) AS after,
              (SELECT v.definition FROM check_versions v JOIN checks c ON c.id = v.check_id
               WHERE v.check_id = $1 AND v.version < c.version ORDER BY v.version DESC LIMIT 1) AS before"#,
    check,
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&mut **tx)
  .await?;
  let empty = serde_json::Value::Object(serde_json::Map::new());
  Ok(audit::diff(
    row.before.as_ref().unwrap_or(&empty),
    row.after.as_ref().unwrap_or(&empty),
  ))
}

fn input_of(check: Check) -> CheckInput {
  CheckInput {
    environment_id: check.environment_id,
    tunnel_id: check.tunnel_id,
    name: check.name,
    config: check.config,
    variables: check.variables,
    enabled: check.enabled,
    interval_seconds: u32::try_from(check.interval_seconds).unwrap_or(0),
    timeout_ms: u32::try_from(check.timeout_ms).ok(),
    retries: u8::try_from(check.retries).unwrap_or(0),
    degraded_ms: check.degraded_ms.and_then(|ms| u32::try_from(ms).ok()),
    failure_threshold: u8::try_from(check.failure_threshold).ok(),
    recovery_threshold: u8::try_from(check.recovery_threshold).ok(),
    policy: check.policy,
    severity: check.severity,
    tags: check.tags,
    runner_labels: check.runner_labels,
    locations: check.locations,
    version: Some(check.version),
  }
}

/// A patch to an optional number, where absent and `null` mean different
/// things: absent keeps the value, `null` turns it off.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Threshold {
  #[default]
  Keep,
  Off,
  Ms(u32),
}

impl<'de> Deserialize<'de> for Threshold {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Option::<u32>::deserialize(deserializer)?.map_or(Self::Off, Self::Ms))
  }
}

/// The fields to change; everything absent keeps its value.
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckPatch {
  /// `null` runs the check with its project's values alone.
  #[serde(default)]
  #[schema(value_type = Option<Uuid>)]
  pub environment_id: Patch<Uuid>,
  /// `null` sends the check's connections straight from its locations.
  #[serde(default)]
  #[schema(value_type = Option<Uuid>)]
  pub tunnel_id: Patch<Uuid>,
  pub name: Option<String>,
  /// Replaces the check's own variables.
  pub variables: Option<BTreeMap<String, String>>,
  /// Replaces the whole definition, in the shape the check's kind takes.
  #[schema(value_type = Option<Object>)]
  pub config: Option<serde_json::Value>,
  pub enabled: Option<bool>,
  pub interval_seconds: Option<u32>,
  pub timeout_ms: Option<u32>,
  pub retries: Option<u8>,
  /// `null` turns the degraded threshold off.
  #[serde(default)]
  #[schema(value_type = Option<u32>)]
  pub degraded_ms: Threshold,
  pub failure_threshold: Option<u8>,
  pub recovery_threshold: Option<u8>,
  pub retry_delay_seconds: Option<u32>,
  pub retry_backoff: Option<RetryBackoff>,
  pub retry_elsewhere: Option<bool>,
  pub location_quorum: Option<u8>,
  pub run_strategy: Option<RunStrategy>,
  pub severity: Option<Severity>,
  pub tags: Option<Vec<String>>,
  /// Replaces the labels a runner must carry to run the check.
  pub runner_labels: Option<Vec<String>>,
  pub locations: Option<Vec<Uuid>>,
  /// As on `PUT`: the version the change started from.
  pub version: Option<i32>,
}

fn patch_policy(policy: &mut RunPolicy, change: &CheckPatch) {
  if let Some(seconds) = change.retry_delay_seconds {
    policy.retry_delay_seconds = seconds;
  }
  if let Some(backoff) = change.retry_backoff {
    policy.retry_backoff = backoff;
  }
  if let Some(elsewhere) = change.retry_elsewhere {
    policy.retry_elsewhere = elsewhere;
  }
  if let Some(quorum) = change.location_quorum {
    policy.location_quorum = quorum;
  }
  if let Some(strategy) = change.run_strategy {
    policy.run_strategy = strategy;
  }
}

/// Change some of a check.
///
/// Changes some of a check's fields, validated as a full update would be.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = CheckPatch, responses((status = 200, body = Check)))]
async fn patch(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(change): Json<CheckPatch>,
) -> ApiResult<Json<Check>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksEdit)?;
  let mut input = input_of(load(&state, access.project_id, id).await?);
  match change.environment_id {
    Patch::Keep => {},
    Patch::Clear => input.environment_id = None,
    Patch::Set(environment) => input.environment_id = Some(environment),
  }
  access.release_environment(input.environment_id)?;
  match change.tunnel_id {
    Patch::Keep => {},
    Patch::Clear => input.tunnel_id = None,
    Patch::Set(tunnel) => input.tunnel_id = Some(tunnel),
  }
  patch_policy(&mut input.policy, &change);
  if let Some(name) = change.name {
    input.name = name;
  }
  if let Some(variables) = change.variables {
    input.variables = variables;
  }
  if let Some(config) = change.config {
    input.config = CheckConfig::from_parts(input.config.kind(), config)?;
  }
  if let Some(enabled) = change.enabled {
    input.enabled = enabled;
  }
  if let Some(seconds) = change.interval_seconds {
    input.interval_seconds = seconds;
  }
  if let Some(ms) = change.timeout_ms {
    input.timeout_ms = Some(ms);
  }
  if let Some(retries) = change.retries {
    input.retries = retries;
  }
  match change.degraded_ms {
    Threshold::Keep => {},
    Threshold::Off => input.degraded_ms = None,
    Threshold::Ms(ms) => input.degraded_ms = Some(ms),
  }
  if let Some(n) = change.failure_threshold {
    input.failure_threshold = Some(n);
  }
  if let Some(n) = change.recovery_threshold {
    input.recovery_threshold = Some(n);
  }
  if let Some(severity) = change.severity {
    input.severity = severity;
  }
  if let Some(tags) = change.tags {
    input.tags = tags;
  }
  if let Some(labels) = change.runner_labels {
    input.runner_labels = labels;
  }
  if let Some(locations) = change.locations {
    input.locations = locations;
  }
  input.version = change.version;
  let valid = validate(&state, &access, input, Some(id)).await?;
  let mut tx = state.db.begin().await?;
  let (_, changed) = store(&mut tx, &access, Some(id), None, &valid, FirstRun::Now).await?;
  if changed {
    let delta = record_version(&mut tx, id, &access).await?;
    audit::record(
      &mut *tx,
      &access,
      "check.updated",
      id,
      json!({ "name": valid.name, "patch": true, "changes": delta }),
    )
    .await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(access.project_id),
      EventKind::CheckUpdated,
      json!({ "checkId": id }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(Json(load(&state, access.project_id, id).await?))
}

/// Duplicate a check.
///
/// A paused copy of the check, to change without touching the original.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/duplicate", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 201, body = Check)))]
async fn duplicate(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<(StatusCode, Json<Check>)> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksEdit)?;
  let original = load(&state, access.project_id, id).await?;
  let mut input = input_of(original);
  input.name = format!("{} (copy)", input.name.chars().take(113).collect::<String>());
  input.enabled = false;
  input.version = None;
  let valid = validate(&state, &access, input, None).await?;
  let mut tx = state.db.begin().await?;
  let (copy, _) = store(&mut tx, &access, None, None, &valid, FirstRun::Now).await?;
  record_version(&mut tx, copy, &access).await?;
  audit::record(&mut *tx, &access, "check.created", copy, json!({ "duplicateOf": id })).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::CheckUpdated,
    json!({ "checkId": copy }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(load(&state, access.project_id, copy).await?)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
  Pause,
  Resume,
  Run,
  Mute,
  Unmute,
  AddTags,
  RemoveTags,
  Delete,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkRequest {
  pub ids: Vec<Uuid>,
  pub action: BulkAction,
  /// `add_tags` and `remove_tags`.
  #[serde(default)]
  pub tags: Vec<String>,
  /// `mute`: when the mute ends.
  pub until: Option<DateTime<Utc>>,
  /// `mute`: why, shown on each check while it is muted.
  #[serde(default)]
  pub reason: Option<String>,
  /// The token from a `confirmation_required` answer. With an API key,
  /// `delete`, and `pause` of more than ten checks, need it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BulkResult {
  /// The checks the action changed; ones it would not change are left out.
  pub checks: Vec<Uuid>,
  /// `run`: the queued jobs.
  pub jobs: Vec<Uuid>,
}

const MAX_BULK: usize = 500;

/// Pausing more checks than this at once with an API key needs confirming.
pub const PAUSE_WITHOUT_CONFIRMATION: usize = 10;

/// Act on many checks.
///
/// One action over many checks, in one transaction: all of them or none.
/// With an API key, `delete` and a `pause` of more than ten checks first
/// answer 428 with the checks they would change and a confirmation token.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/checks/bulk", tag = "checks", params(("org" = String, Path), ("project" = String, Path)),
  request_body = BulkRequest, responses((status = 200, body = BulkResult),
    (status = 428, body = ErrorBody, description = "The action needs confirming; resend it with `confirmation`")))]
async fn bulk(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<BulkRequest>,
) -> ApiResult<Json<BulkResult>> {
  let ids: Vec<Uuid> = request
    .ids
    .iter()
    .copied()
    .collect::<BTreeSet<_>>()
    .into_iter()
    .collect();
  if ids.is_empty() || ids.len() > MAX_BULK {
    return Err(ApiError::invalid("ids", format!("between 1 and {MAX_BULK} checks")));
  }
  let tags: Vec<String> = request
    .tags
    .iter()
    .map(|t| t.trim().to_lowercase())
    .filter(|t| !t.is_empty())
    .collect();
  if matches!(request.action, BulkAction::AddTags | BulkAction::RemoveTags) && tags.is_empty() {
    return Err(ApiError::invalid("tags", "name at least one tag"));
  }
  if tags.iter().any(|t| t.len() > 40) {
    return Err(ApiError::invalid("tags", "tags are at most 40 characters"));
  }
  access.allow(if request.action == BulkAction::Run {
    ProjectAction::ChecksRun
  } else {
    ProjectAction::ChecksEdit
  })?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.project_id, &ids).await?;
  confirm_bulk(&state, &access, &request, &ids, &tags).await?;

  let mut jobs = Vec::new();
  let changed: Vec<Uuid> = match request.action {
    BulkAction::Pause | BulkAction::Resume => {
      set_enabled(&mut tx, access.project_id, &ids, request.action == BulkAction::Resume).await?
    },
    BulkAction::AddTags => add_tags(&mut tx, access.project_id, &ids, &tags).await?,
    BulkAction::RemoveTags => remove_tags(&mut tx, access.project_id, &ids, &tags).await?,
    BulkAction::Mute => {
      let until = request
        .until
        .ok_or_else(|| ApiError::invalid("until", "say when the mute ends"))?;
      let reason = super::checks::mute_reason(request.reason.as_deref())?;
      set_muted(&mut tx, &access, &ids, Some((until, reason))).await?
    },
    BulkAction::Unmute => set_muted(&mut tx, &access, &ids, None).await?,
    BulkAction::Run => {
      let (checks, queued) = queue_runs(&state, &mut tx, &access, &ids).await?;
      jobs = queued;
      checks
    },
    BulkAction::Delete => {
      let removed = delete_checks(&mut tx, &access, &ids).await?;
      tx.commit().await?;
      forget_artifacts(&state, access.org_id, removed.clone());
      return Ok(Json(BulkResult { checks: removed, jobs }));
    },
  };

  let edits_definition = matches!(
    request.action,
    BulkAction::Pause | BulkAction::Resume | BulkAction::AddTags | BulkAction::RemoveTags
  );
  for &check in &changed {
    let delta = if edits_definition {
      sync_schedules(&mut tx, check, FirstRun::Spread).await?;
      Some(record_version(&mut tx, check, &access).await?)
    } else {
      None
    };
    if request.action != BulkAction::Run {
      audit::record(
        &mut *tx,
        &access,
        "check.updated",
        check,
        json!({ "bulk": request.action, "tags": tags, "until": request.until, "changes": delta }),
      )
      .await?;
      publish(
        &mut *tx,
        access.org_id,
        Some(access.project_id),
        EventKind::CheckUpdated,
        json!({ "checkId": check }),
      )
      .await?;
    }
  }
  tx.commit().await?;
  Ok(Json(BulkResult { checks: changed, jobs }))
}

/// Deletes the stored runs' files of checks just deleted, off the request.
fn forget_artifacts(state: &AppState, org: Uuid, checks: Vec<Uuid>) {
  let storage = state.storage.clone();
  tokio::spawn(async move {
    for check in checks {
      let prefix = format!("orgs/{org}/checks/{check}");
      if let Err(error) = storage.delete_prefix(&prefix).await {
        tracing::warn!(%error, prefix, "deleting a check's artifacts failed");
      }
    }
  });
}

/// Holds a delete, or a pause that would stop more than ten checks, made
/// with an API key or by an agent until it comes back with a confirmation
/// for exactly those checks.
async fn confirm_bulk(
  state: &AppState,
  access: &ProjectAccess,
  request: &BulkRequest,
  ids: &[Uuid],
  tags: &[String],
) -> ApiResult<()> {
  if access.actor.credential().is_none() || !matches!(request.action, BulkAction::Delete | BulkAction::Pause) {
    return Ok(());
  }
  let affected = sqlx::query!(
    "SELECT id, name FROM checks WHERE id = ANY($1) AND project_id = $2 AND ($3 OR enabled) ORDER BY name, id",
    ids,
    access.project_id,
    request.action == BulkAction::Delete,
  )
  .fetch_all(&state.db)
  .await?;
  let count = affected.len();
  if request.action == BulkAction::Pause && count <= PAUSE_WITHOUT_CONFIRMATION {
    return Ok(());
  }
  let (verb, consequence) = match request.action {
    BulkAction::Delete => ("deletes", " with their runs"),
    _ => ("pauses", ", which stop running until resumed"),
  };
  let summary = format!(
    "This {verb} {count} {}{consequence}.",
    if count == 1 { "check" } else { "checks" }
  );
  let plan = json!({
    "action": request.action,
    "checks": affected.iter().map(|check| json!({ "id": check.id, "name": check.name })).collect::<Vec<_>>(),
  });
  let sent = json!({ "ids": ids, "action": request.action, "tags": tags, "until": request.until });
  confirm::require(
    state,
    access,
    "checks.bulk",
    &sent,
    plan,
    request.confirmation.as_deref(),
    &summary,
  )
}

type Tx<'a> = Transaction<'a, Postgres>;

/// Locks the checks for the action, once they are all the project's.
async fn lock(tx: &mut Tx<'_>, project: Uuid, ids: &[Uuid]) -> ApiResult<()> {
  hold_schedules(tx, Scheduled::Checks(ids)).await?;
  let found = sqlx::query_scalar!(
    "SELECT id FROM checks WHERE id = ANY($1) AND project_id = $2 FOR UPDATE",
    ids,
    project,
  )
  .fetch_all(&mut **tx)
  .await?;
  if found.len() != ids.len() {
    return Err(ApiError::NotFound("check"));
  }
  Ok(())
}

async fn set_enabled(tx: &mut Tx<'_>, project: Uuid, ids: &[Uuid], enabled: bool) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    "UPDATE checks SET enabled = $3, version = version + 1, updated_at = now()
     WHERE id = ANY($1) AND project_id = $2 AND enabled <> $3 RETURNING id",
    ids,
    project,
    enabled,
  )
  .fetch_all(&mut **tx)
  .await
}

/// Checks that would pass twenty tags are left out rather than failing the lot.
async fn add_tags(tx: &mut Tx<'_>, project: Uuid, ids: &[Uuid], tags: &[String]) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    r#"UPDATE checks SET tags = (SELECT array_agg(DISTINCT t ORDER BY t) FROM unnest(tags || $3::text[]) t),
                         version = version + 1, updated_at = now()
       WHERE id = ANY($1) AND project_id = $2 AND NOT (tags @> $3::text[])
         AND cardinality(ARRAY(SELECT DISTINCT unnest(tags || $3::text[]))) <= 20
       RETURNING id"#,
    ids,
    project,
    tags,
  )
  .fetch_all(&mut **tx)
  .await
}

async fn remove_tags(tx: &mut Tx<'_>, project: Uuid, ids: &[Uuid], tags: &[String]) -> sqlx::Result<Vec<Uuid>> {
  sqlx::query_scalar!(
    r#"UPDATE checks SET tags = ARRAY(SELECT t FROM unnest(tags) t WHERE NOT (t = ANY($3)) ORDER BY t),
                         version = version + 1, updated_at = now()
       WHERE id = ANY($1) AND project_id = $2 AND tags && $3::text[]
       RETURNING id"#,
    ids,
    project,
    tags,
  )
  .fetch_all(&mut **tx)
  .await
}

/// Mutes for `until` with who did it and why, or unmutes with `None`.
async fn set_muted(
  tx: &mut Tx<'_>,
  access: &ProjectAccess,
  ids: &[Uuid],
  mute: Option<(DateTime<Utc>, Option<&str>)>,
) -> sqlx::Result<Vec<Uuid>> {
  let muted = mute.is_some();
  sqlx::query_scalar!(
    "UPDATE checks SET muted_until = $3, mute_reason = $4, muted_by_user = $5, muted_by_key = $6
     WHERE id = ANY($1) AND project_id = $2 RETURNING id",
    ids,
    access.project_id,
    mute.map(|(until, _)| until),
    mute.and_then(|(_, reason)| reason),
    access.actor.user_id().filter(|_| muted),
    access.actor.key_id().filter(|_| muted),
  )
  .fetch_all(&mut **tx)
  .await
}

/// A run of every check at each of its locations; heartbeats have none to queue.
async fn queue_runs(
  state: &AppState,
  tx: &mut Tx<'_>,
  access: &ProjectAccess,
  ids: &[Uuid],
) -> ApiResult<(Vec<Uuid>, Vec<Uuid>)> {
  let queued = sqlx::query!(
    r#"INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, created_by)
       SELECT $1, $5, cl.check_id, cl.location_id, 'run', 'manual', $3
       FROM check_locations cl JOIN checks c ON c.id = cl.check_id JOIN locations l ON l.id = cl.location_id
       WHERE cl.check_id = ANY($2) AND c.project_id = $5 AND c.kind <> $4 AND l.paused_at IS NULL
       RETURNING id, check_id AS "check_id!", location_id, browser IS NOT NULL AS "browser!""#,
    access.org_id,
    ids,
    access.actor.user_id(),
    CheckKind::Heartbeat.as_str(),
    access.project_id,
  )
  .fetch_all(&mut **tx)
  .await?;
  state
    .billing
    .admit_queued(
      state,
      access.org_id,
      queued.iter().map(|job| (job.location_id, job.browser)),
    )
    .await?;
  let locations: BTreeSet<Uuid> = queued.iter().map(|job| job.location_id).collect();
  for location in locations {
    wake_location(&mut **tx, location).await?;
  }
  let checks: BTreeSet<Uuid> = queued.iter().map(|job| job.check_id).collect();
  Ok((
    checks.into_iter().collect(),
    queued.into_iter().map(|job| job.id).collect(),
  ))
}

async fn delete_checks(tx: &mut Tx<'_>, access: &ProjectAccess, ids: &[Uuid]) -> ApiResult<Vec<Uuid>> {
  crate::api::status::components::refuse_shown(tx, access.project_id, ids).await?;
  let deleted = sqlx::query!(
    "DELETE FROM checks WHERE id = ANY($1) AND project_id = $2 RETURNING id, name",
    ids,
    access.project_id,
  )
  .fetch_all(&mut **tx)
  .await?;
  sqlx::query!("DELETE FROM runs WHERE check_id = ANY($1)", ids)
    .execute(&mut **tx)
    .await?;
  for check in &deleted {
    audit::record(
      &mut **tx,
      access,
      "check.deleted",
      check.id,
      json!({ "name": check.name }),
    )
    .await?;
    publish(
      &mut **tx,
      access.org_id,
      Some(access.project_id),
      EventKind::CheckUpdated,
      json!({ "checkId": check.id, "deleted": true }),
    )
    .await?;
  }
  Ok(deleted.into_iter().map(|check| check.id).collect())
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckVersion {
  pub version: i32,
  /// The check input that recreates this version.
  pub definition: serde_json::Value,
  pub actor_name: Option<String>,
  pub actor_key: Option<String>,
  pub created_at: DateTime<Utc>,
}

/// List a check's versions.
///
/// The check's saved definitions, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/versions", tag = "checks",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Page<CheckVersion>)))]
async fn versions(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Page<CheckVersion>>> {
  let (_, _, id) = path;
  let rows = sqlx::query_as!(
    CheckVersion,
    r#"SELECT v.version, v.definition, u.name AS "actor_name?", k.name AS "actor_key?", v.created_at
       FROM check_versions v
       JOIN checks c ON c.id = v.check_id
       LEFT JOIN users u ON u.id = v.actor_user
       LEFT JOIN api_keys k ON k.id = v.actor_key
       WHERE v.check_id = $1 AND c.project_id = $2
       ORDER BY v.version DESC LIMIT 100"#,
    id,
    access.project_id,
  )
  .fetch_all(&state.db)
  .await?;
  if rows.is_empty() {
    load(&state, access.project_id, id).await?;
  }
  Ok(Json(Page::all(rows)))
}
