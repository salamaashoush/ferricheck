//! Monitoring as code: a project's checks declared in a repository and
//! synced by `ferricheck deploy`. Each declared check has a key; the sync
//! creates, updates or (with `prune`) deletes key-managed checks so the
//! project matches the declaration. Checks made in the web app have no key
//! and are never touched.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::State;
use ferricheck_core::{CheckConfig, RunPolicy};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::check_edits::record_version;
use crate::api::checks::{CheckInput, FirstRun, Validated, store, validate};
use crate::auth::{ClientIp, OrgAccess};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::plans;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(deploy))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployCheck {
  /// Stable identity across deploys: `^[a-z0-9][a-z0-9_-]*$`.
  pub key: String,
  pub name: String,
  #[serde(flatten)]
  pub config: CheckConfig,
  #[serde(default = "yes")]
  pub enabled: bool,
  pub interval_seconds: u32,
  pub timeout_ms: Option<u32>,
  #[serde(default)]
  pub retries: u8,
  pub degraded_ms: Option<u32>,
  pub failure_threshold: Option<u8>,
  pub recovery_threshold: Option<u8>,
  #[serde(flatten)]
  pub policy: RunPolicy,
  #[serde(default)]
  pub tags: Vec<String>,
  /// Location slugs, so a declaration reads the same in every organization.
  #[serde(default)]
  pub locations: Vec<String>,
}

const fn yes() -> bool {
  true
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployRequest {
  /// The project's slug.
  pub project: String,
  pub checks: Vec<DeployCheck>,
  /// Report what would change without changing it.
  #[serde(default)]
  pub dry_run: bool,
  /// Delete key-managed checks the declaration no longer lists.
  #[serde(default = "yes")]
  pub prune: bool,
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployResult {
  pub created: Vec<String>,
  pub updated: Vec<String>,
  pub unchanged: Vec<String>,
  pub deleted: Vec<String>,
  pub dry_run: bool,
}

fn valid_key(key: &str) -> bool {
  let mut chars = key.chars();
  chars
    .next()
    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    && key.len() <= 63
    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

async fn location_ids(state: &AppState, org: Uuid, slugs: &BTreeSet<&str>) -> ApiResult<BTreeMap<String, Uuid>> {
  let names: Vec<String> = slugs.iter().map(|s| (*s).to_owned()).collect();
  let rows = sqlx::query!(
    // A private location shadows a public one of the same slug.
    r#"SELECT DISTINCT ON (slug) slug, id FROM locations
       WHERE slug = ANY($1) AND (org_id IS NULL OR org_id = $2) AND id <> $3
       ORDER BY slug, org_id NULLS LAST"#,
    &names,
    org,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_all(&state.db)
  .await?;
  let found: BTreeMap<String, Uuid> = rows.into_iter().map(|row| (row.slug, row.id)).collect();
  if let Some(missing) = slugs.iter().find(|slug| !found.contains_key(**slug)) {
    return Err(ApiError::Unprocessable(format!("unknown location `{missing}`")));
  }
  Ok(found)
}

struct Prepared {
  keys: BTreeSet<String>,
  existing: BTreeMap<String, Uuid>,
  validated: Vec<(String, Option<Uuid>, Validated)>,
}

/// Validates the whole declaration before anything is written.
async fn prepare(state: &AppState, org: Uuid, project: Uuid, checks: Vec<DeployCheck>) -> ApiResult<Prepared> {
  let mut keys: BTreeSet<String> = BTreeSet::new();
  for check in &checks {
    if !valid_key(&check.key) {
      return Err(ApiError::Unprocessable(format!("`{}` is not a valid key", check.key)));
    }
    if !keys.insert(check.key.clone()) {
      return Err(ApiError::Unprocessable(format!(
        "key `{}` is declared twice",
        check.key
      )));
    }
  }
  let slugs: BTreeSet<&str> = checks
    .iter()
    .flat_map(|c| c.locations.iter().map(String::as_str))
    .collect();
  let locations = location_ids(state, org, &slugs).await?;
  let existing: BTreeMap<String, Uuid> = sqlx::query!(
    r#"SELECT key AS "key!", id FROM checks WHERE project_id = $1 AND key IS NOT NULL"#,
    project
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| (row.key, row.id))
  .collect();

  let mut validated = Vec::with_capacity(checks.len());
  for check in checks {
    let current = existing.get(&check.key).copied();
    let input = CheckInput {
      project_id: project,
      name: check.name,
      config: check.config,
      enabled: check.enabled,
      interval_seconds: check.interval_seconds,
      timeout_ms: check.timeout_ms,
      retries: check.retries,
      degraded_ms: check.degraded_ms,
      failure_threshold: check.failure_threshold,
      recovery_threshold: check.recovery_threshold,
      policy: check.policy,
      tags: check.tags,
      locations: check
        .locations
        .iter()
        .filter_map(|slug| locations.get(slug).copied())
        .collect(),
      version: None,
    };
    let valid = validate(state, org, input, current)
      .await
      .map_err(|error| ApiError::Unprocessable(format!("{}: {error}", check.key)))?;
    validated.push((check.key, current, valid));
  }

  Ok(Prepared {
    keys,
    existing,
    validated,
  })
}

/// Every check counted together, once the whole declaration is applied.
async fn within_plan(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, org: Uuid) -> ApiResult<()> {
  let plan = sqlx::query!(
    r#"SELECT o.plan, count(c.id) AS "all!", count(c.id) FILTER (WHERE c.kind IN ('browser', 'performance')) AS "browser!"
       FROM organizations o LEFT JOIN checks c ON c.org_id = o.id WHERE o.id = $1 GROUP BY o.plan"#,
    org
  )
  .fetch_one(&mut **tx)
  .await?;
  let limits = plans::limits(&plan.plan);
  if plan.all > limits.max_checks || plan.browser > limits.max_browser_checks {
    return Err(ApiError::Unprocessable(format!(
      "this deploy would leave {} checks ({} browser); your plan allows {} ({} browser)",
      plan.all, plan.browser, limits.max_checks, limits.max_browser_checks
    )));
  }

  Ok(())
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/deploy", tag = "checks", params(("org" = String, Path)),
  request_body = DeployRequest, responses((status = 200, body = DeployResult)))]
async fn deploy(
  State(state): State<AppState>,
  access: OrgAccess,
  ip: ClientIp,
  Json(request): Json<DeployRequest>,
) -> ApiResult<Json<DeployResult>> {
  access.write()?;
  let project = sqlx::query_scalar!(
    "SELECT id FROM projects WHERE org_id = $1 AND slug = $2",
    access.org_id,
    request.project
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::Unprocessable(format!("no project `{}`", request.project)))?;

  let Prepared {
    keys,
    existing,
    validated,
  } = prepare(&state, access.org_id, project, request.checks).await?;

  let mut result = DeployResult {
    dry_run: request.dry_run,
    ..DeployResult::default()
  };
  let mut tx = state.db.begin().await?;
  let mut changed = Vec::new();
  for (key, current, valid) in &validated {
    let (id, did_change) = store(&mut tx, access.org_id, *current, Some(key), valid, FirstRun::Spread)
      .await
      .map_err(|error| ApiError::Unprocessable(format!("{key}: {error}")))?;
    match (current, did_change) {
      (None, _) => result.created.push(key.clone()),
      (Some(_), true) => result.updated.push(key.clone()),
      (Some(_), false) => result.unchanged.push(key.clone()),
    }
    if did_change {
      record_version(&mut tx, id, &access).await?;
      changed.push(id);
    }
  }
  let mut pruned = Vec::new();
  if request.prune {
    for (key, id) in &existing {
      if !keys.contains(key) {
        result.deleted.push(key.clone());
        pruned.push(*id);
      }
    }
    sqlx::query!("DELETE FROM runs WHERE check_id = ANY($1)", &pruned)
      .execute(&mut *tx)
      .await?;
    sqlx::query!("DELETE FROM checks WHERE id = ANY($1)", &pruned)
      .execute(&mut *tx)
      .await?;
  }

  within_plan(&mut tx, access.org_id).await?;

  if request.dry_run {
    tx.rollback().await?;
    return Ok(Json(result));
  }
  for id in changed.iter().chain(&pruned) {
    publish(&mut *tx, access.org_id, "check.updated", json!({ "checkId": id })).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    ip,
    "checks.deployed",
    &request.project,
    json!({ "created": result.created, "updated": result.updated, "deleted": result.deleted }),
  )
  .await?;
  tx.commit().await?;
  for id in pruned {
    let storage = state.storage.clone();
    let prefix = format!("orgs/{}/checks/{id}", access.org_id);
    tokio::spawn(async move {
      if let Err(error) = storage.delete_prefix(&prefix).await {
        tracing::warn!(%error, prefix, "deleting a pruned check's artifacts failed");
      }
    });
  }
  Ok(Json(result))
}

#[cfg(test)]
mod tests {
  use super::valid_key;

  #[test]
  fn keys_are_slugs() {
    assert!(valid_key("checkout-api"));
    assert!(valid_key("a_1"));
    assert!(!valid_key("-x"));
    assert!(!valid_key("Upper"));
    assert!(!valid_key(""));
  }
}
