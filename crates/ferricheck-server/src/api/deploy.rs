//! Monitoring as code: a project's checks declared in a repository and
//! synced by `ferricheck deploy`. Each declared check has a key; the sync
//! creates, updates or (with `prune`) deletes key-managed checks so the
//! project matches the declaration. Checks made in the web app have no key
//! and are never touched, until an export hands them to code.
//!
//! The file is the project's configuration as code: its checks, values,
//! environments, alert routes and maintenance windows (`deploy_alerts`).
//!
//! A deploy manages the checks of one project and environment. The same
//! declaration deployed with `environment = "staging"` and then
//! `"production"` keeps one set of checks in each, reading each
//! environment's variables from the declaration's overlay for it.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use ferricheck_core::{CheckConfig, RunPolicy, Severity};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::check_edits::record_version;
use crate::api::checks::{
  CheckFilter, CheckInput, Declared, FirstRun, Scheduled, Validated, fetch_all, hold_schedules, store, validate_with,
};
use crate::api::deploy_alerts::{self, Changes, DeployAlerts, DeployWindow};
use crate::api::variables::{self, Scope};
use crate::api::{audit, confirm};
use crate::auth::{ProjectAccess, Within};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::Json;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(deploy)).routes(routes!(export))
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployCheck {
  /// Stable identity across deploys: `^[a-z0-9][a-z0-9_-]*$`.
  pub key: String,
  pub name: String,
  #[serde(flatten)]
  pub config: CheckConfig,
  /// The check's own variable values, over the environment's and project's.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub variables: BTreeMap<String, String>,
  #[serde(default = "yes")]
  pub enabled: bool,
  pub interval_seconds: u32,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timeout_ms: Option<u32>,
  #[serde(default)]
  pub retries: u8,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub degraded_ms: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub failure_threshold: Option<u8>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub recovery_threshold: Option<u8>,
  #[serde(flatten)]
  pub policy: RunPolicy,
  #[serde(default)]
  pub severity: Severity,
  #[serde(default)]
  pub tags: Vec<String>,
  /// Labels a runner must carry, every one of them, to run the check.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub runner_labels: Vec<String>,
  /// Location slugs, so a declaration reads the same in every organization.
  #[serde(default)]
  pub locations: Vec<String>,
  /// The name of one of the project's tunnels for the check's connections
  /// to leave through.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tunnel: Option<String>,
}

const fn yes() -> bool {
  true
}

/// An environment's values in a declaration, over the project's.
#[derive(Debug, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EnvironmentOverlay {
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub variables: BTreeMap<String, String>,
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, SecretReference>,
}

/// A secret a declaration names: where in which of the organization's
/// stores its value is. A file never carries a secret's value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretReference {
  /// The store, by name.
  pub store: String,
  /// Where in it, such as `web/stripe#api_key`.
  pub reference: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployRequest {
  /// The environment the declared checks run in, by name. The deploy
  /// creates, updates and prunes only the project's checks in it.
  #[serde(default)]
  pub environment: Option<String>,
  /// The project's variables. Each one listed is set; others are left as
  /// they are.
  #[serde(default)]
  pub variables: BTreeMap<String, String>,
  /// The project's secrets read from a store. Each one listed is set;
  /// others are left as they are.
  #[serde(default)]
  pub secrets: BTreeMap<String, SecretReference>,
  /// Environments by name, each with its variables and secrets over the
  /// project's. Missing ones are created; none is deleted.
  #[serde(default)]
  pub environments: BTreeMap<String, EnvironmentOverlay>,
  pub checks: Vec<DeployCheck>,
  /// The project's alert routes. Each one listed is created or updated by
  /// key; with `prune`, the project's keyed routes not listed are removed.
  #[serde(default)]
  pub alerts: DeployAlerts,
  /// The project's maintenance windows, by key as `alerts` are.
  #[serde(default)]
  pub maintenance: Vec<DeployWindow>,
  /// Report what would change without changing it.
  #[serde(default)]
  pub dry_run: bool,
  /// Delete key-managed checks, routes and windows the declaration no
  /// longer lists.
  #[serde(default = "yes")]
  pub prune: bool,
  /// The token from a `confirmation_required` answer. A deploy made with an
  /// API key that would delete checks needs it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeployResult {
  pub created: Vec<String>,
  pub updated: Vec<String>,
  pub unchanged: Vec<String>,
  pub deleted: Vec<String>,
  /// Environments the deploy created.
  pub environments: Vec<String>,
  /// Variables and secrets it created or changed: `NAME` for the
  /// project's, `environment/NAME` for an environment's.
  pub variables: Vec<String>,
  /// The project's alert routes, by key.
  pub routes: Changes,
  /// The project's maintenance windows, by key.
  pub maintenance: Changes,
  pub dry_run: bool,
}

pub(crate) fn valid_key(key: &str) -> bool {
  let mut chars = key.chars();
  chars
    .next()
    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    && key.len() <= 63
    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub(crate) async fn location_ids(
  state: &AppState,
  org: Uuid,
  slugs: &BTreeSet<&str>,
) -> ApiResult<BTreeMap<String, Uuid>> {
  let names: Vec<String> = slugs.iter().map(|s| (*s).to_owned()).collect();
  let rows = sqlx::query!(
    // A private location shadows a public one of the same slug.
    r#"SELECT DISTINCT ON (slug) slug, id FROM locations
       WHERE slug = ANY($1) AND (org_id IS NULL OR org_id = $2) AND id <> $3 AND deleted_at IS NULL
       ORDER BY slug, org_id NULLS LAST"#,
    &names,
    org,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_all(&state.db)
  .await?;
  let found: BTreeMap<String, Uuid> = rows.into_iter().map(|row| (row.slug, row.id)).collect();
  if let Some(missing) = slugs.iter().find(|slug| !found.contains_key(**slug)) {
    return Err(ApiError::Unprocessable(format!("unknown location {missing}")));
  }
  Ok(found)
}

/// The environments and variables a declaration sets, validated, with an id
/// chosen for each environment it creates so its checks can name it before
/// it exists.
struct Configuration {
  /// The environment the checks run in.
  environment: Option<Uuid>,
  /// Each declared environment: name, id, whether it is new, its values.
  environments: Vec<(String, Uuid, bool, Values)>,
  values: Values,
}

/// The variables and secrets one scope of a declaration sets.
#[derive(Clone)]
struct Values {
  variables: BTreeMap<String, String>,
  secrets: BTreeMap<String, SecretReference>,
}

impl Values {
  fn read(
    field: &str,
    variables: &BTreeMap<String, String>,
    secrets: &BTreeMap<String, SecretReference>,
  ) -> ApiResult<Self> {
    variables::validate_values(&format!("{field}variables"), variables)?;
    let names: BTreeMap<String, String> = secrets.keys().map(|name| (name.clone(), String::new())).collect();
    variables::validate_values(&format!("{field}secrets"), &names)?;
    if let Some(name) = secrets.keys().find(|name| variables.contains_key(*name)) {
      return Err(ApiError::invalid(
        format!("{field}secrets"),
        format!("{name} is declared as both a variable and a secret"),
      ));
    }
    if let Some((name, _)) = secrets.iter().find(|(_, secret)| {
      secret.store.trim().is_empty() || secret.reference.trim().is_empty() || secret.reference.len() > 512
    }) {
      return Err(ApiError::invalid(
        format!("{field}secrets.{name}"),
        "a store and where in it the value is, such as web/stripe#api_key",
      ));
    }
    Ok(Self {
      variables: variables.clone(),
      secrets: secrets.clone(),
    })
  }

  fn names(&self) -> impl Iterator<Item = String> + '_ {
    self.variables.keys().chain(self.secrets.keys()).cloned()
  }

  fn declared(&self) -> impl Iterator<Item = (&String, variables::Declared<'_>)> {
    let plain = self
      .variables
      .iter()
      .map(|(name, value)| (name, variables::Declared::Plain(value)));
    let secrets = self.secrets.iter().map(|(name, secret)| {
      (
        name,
        variables::Declared::Reference {
          store: secret.store.trim(),
          reference: secret.reference.trim(),
        },
      )
    });
    plain.chain(secrets)
  }
}

impl Configuration {
  async fn read(state: &AppState, access: &ProjectAccess, request: &DeployRequest) -> ApiResult<Self> {
    let project = access.project_id;
    let values = Values::read("", &request.variables, &request.secrets)?;
    let mut overlays = BTreeMap::new();
    for (name, overlay) in &request.environments {
      if !crate::api::environments::valid_name(name) {
        return Err(ApiError::invalid(
          format!("environments.{name}"),
          "an environment name like staging: lowercase letters, digits, dashes and underscores",
        ));
      }
      overlays.insert(
        name.clone(),
        Values::read(&format!("environments.{name}."), &overlay.variables, &overlay.secrets)?,
      );
    }
    let existing: BTreeMap<String, Uuid> =
      sqlx::query!("SELECT id, name FROM environments WHERE project_id = $1", project)
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(|row| (row.name, row.id))
        .collect();
    let environments: Vec<_> = overlays
      .into_iter()
      .map(|(name, values)| {
        let (id, new) = existing
          .get(&name)
          .map_or_else(|| (Uuid::now_v7(), true), |id| (*id, false));
        (name, id, new, values)
      })
      .collect();
    let environment = match &request.environment {
      None => None,
      Some(name) => Some(
        environments
          .iter()
          .find(|(declared, ..)| declared == name)
          .map(|(_, id, ..)| *id)
          .or_else(|| existing.get(name).copied())
          .ok_or_else(|| {
            ApiError::invalid(
              "environment",
              format!(
                "project {} has no environment {name}; declare it under [environments.{name}]",
                access.project_slug
              ),
            )
          })?,
      ),
    };
    Ok(Self {
      environment,
      environments,
      values,
    })
  }

  /// What the checks may name before the transaction that creates it.
  fn declared(&self) -> Declared {
    let mut names: BTreeSet<String> = self.values.names().collect();
    let mut environment = None;
    if let Some((_, id, new, values)) = self
      .environments
      .iter()
      .find(|(_, id, ..)| Some(*id) == self.environment)
    {
      names.extend(values.names());
      environment = new.then_some(*id);
    }
    Declared {
      variables: names,
      environment,
    }
  }

  /// Creates the new environments and sets the variables. Changing either
  /// takes what changing them in the web app takes: a project admin, and
  /// for a key the `secrets:write` scope.
  async fn apply(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    access: &ProjectAccess,
    result: &mut DeployResult,
  ) -> ApiResult<()> {
    let project = access.project_id;
    for (name, id, new, _) in &self.environments {
      if *new {
        sqlx::query!(
          "INSERT INTO environments (id, org_id, project_id, name) VALUES ($1, $2, $3, $4)",
          id,
          access.org_id,
          project,
          name,
        )
        .execute(&mut **tx)
        .await?;
        audit::record(
          &mut **tx,
          access,
          "environment.created",
          name,
          json!({ "projectId": project, "environmentId": id, "deploy": true }),
        )
        .await?;
        result.environments.push(name.clone());
      }
    }
    let project_scope = Scope {
      project: Some(project),
      environment: None,
    };
    for (name, declared) in self.values.declared() {
      if variables::set_declared(tx, access, project_scope, name, declared, json!({ "deploy": true }))
        .await?
        .is_some()
      {
        result.variables.push(name.clone());
      }
    }
    for (environment, id, _, values) in &self.environments {
      let scope = Scope {
        project: Some(project),
        environment: Some(*id),
      };
      for (name, declared) in values.declared() {
        if variables::set_declared(tx, access, scope, name, declared, json!({ "deploy": true }))
          .await?
          .is_some()
        {
          result.variables.push(format!("{environment}/{name}"));
        }
      }
    }
    if !result.environments.is_empty() || !result.variables.is_empty() {
      access.allow(ProjectAction::ValuesEdit).map_err(|error| match error {
        ApiError::Forbidden(_) => {
          ApiError::Forbidden("this deploy changes variables or environments, which only a project admin can")
        },
        other => other,
      })?;
    }
    Ok(())
  }
}

struct Prepared {
  keys: BTreeSet<String>,
  existing: BTreeMap<String, Uuid>,
  validated: Vec<(String, Option<Uuid>, Validated)>,
}

/// Validates the whole declaration before anything is written.
async fn prepare(
  state: &AppState,
  org: Uuid,
  project: Uuid,
  configuration: &Configuration,
  checks: Vec<DeployCheck>,
) -> ApiResult<Prepared> {
  let mut keys: BTreeSet<String> = BTreeSet::new();
  for check in &checks {
    if !valid_key(&check.key) {
      return Err(ApiError::Unprocessable(format!("{} is not a valid key", check.key)));
    }
    if !keys.insert(check.key.clone()) {
      return Err(ApiError::Unprocessable(format!("key {} is declared twice", check.key)));
    }
  }
  let slugs: BTreeSet<&str> = checks
    .iter()
    .flat_map(|c| c.locations.iter().map(String::as_str))
    .collect();
  let locations = location_ids(state, org, &slugs).await?;
  let existing: BTreeMap<String, Uuid> = sqlx::query!(
    r#"SELECT key AS "key!", id FROM checks
       WHERE project_id = $1 AND environment_id IS NOT DISTINCT FROM $2 AND key IS NOT NULL"#,
    project,
    configuration.environment,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| (row.key, row.id))
  .collect();

  let declared = configuration.declared();
  let mut validated = Vec::with_capacity(checks.len());
  for check in checks {
    let current = existing.get(&check.key).copied();
    let tunnel_id = match &check.tunnel {
      Some(name) => Some(
        crate::api::tunnels::resolve(state, project, name, crate::auth::Opener::NOBODY)
          .await
          .map_err(|error| ApiError::Unprocessable(format!("{}: {error}", check.key)))?,
      ),
      None => None,
    };
    let input = CheckInput {
      environment_id: configuration.environment,
      tunnel_id,
      name: check.name,
      config: check.config,
      variables: check.variables,
      enabled: check.enabled,
      interval_seconds: check.interval_seconds,
      timeout_ms: check.timeout_ms,
      retries: check.retries,
      degraded_ms: check.degraded_ms,
      failure_threshold: check.failure_threshold,
      recovery_threshold: check.recovery_threshold,
      policy: check.policy,
      severity: check.severity,
      tags: check.tags,
      runner_labels: check.runner_labels,
      locations: check
        .locations
        .iter()
        .filter_map(|slug| locations.get(slug).copied())
        .collect(),
      version: None,
    };
    let valid = validate_with(state, org, project, input, current, &declared)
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
async fn within_plan(state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, org: Uuid) -> ApiResult<()> {
  let plan = sqlx::query!(
    r#"SELECT o.plan, count(c.id) AS "all!", count(c.id) FILTER (WHERE c.kind IN ('browser', 'performance')) AS "browser!"
       FROM organizations o LEFT JOIN checks c ON c.org_id = o.id WHERE o.id = $1 GROUP BY o.plan"#,
    org
  )
  .fetch_one(&mut **tx)
  .await?;
  let limits = state.effective_limits(&plan.plan);
  if plan.all > limits.max_checks || plan.browser > limits.max_browser_checks {
    return Err(ApiError::Unprocessable(format!(
      "this deploy would leave {} checks ({} browser); your plan allows {} ({} browser)",
      plan.all, plan.browser, limits.max_checks, limits.max_browser_checks
    )));
  }

  Ok(())
}

/// Deploy a declaration.
///
/// Syncs the project to the declaration. With an API key, a deploy that
/// would delete checks first answers 428 with the plan and a confirmation
/// token, and changes nothing.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/deploy", tag = "checks", params(("org" = String, Path), ("project" = String, Path)),
  request_body = DeployRequest, responses((status = 200, body = DeployResult),
    (status = 428, body = ErrorBody, description = "The deploy deletes checks; resend it with `confirmation`")))]
async fn deploy(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<DeployRequest>,
) -> ApiResult<Json<DeployResult>> {
  let declared = json!({
    "project": access.project_slug,
    "environment": request.environment,
    "variables": request.variables,
    "secrets": serde_json::to_value(&request.secrets).map_err(anyhow::Error::from)?,
    "environments": serde_json::to_value(&request.environments).map_err(anyhow::Error::from)?,
    "checks": serde_json::to_value(&request.checks).map_err(anyhow::Error::from)?,
    "alerts": serde_json::to_value(&request.alerts).map_err(anyhow::Error::from)?,
    "maintenance": serde_json::to_value(&request.maintenance).map_err(anyhow::Error::from)?,
    "prune": request.prune,
  });
  access.allow(ProjectAction::ChecksEdit)?;
  let project = access.project_id;
  let configuration = Configuration::read(&state, &access, &request).await?;
  access.release_environment(configuration.environment)?;

  let Prepared {
    keys,
    existing,
    validated,
  } = prepare(&state, access.org_id, project, &configuration, request.checks).await?;
  let alerting = deploy_alerts::prepare(&state, &access, &request.alerts, &request.maintenance).await?;

  let mut result = DeployResult {
    dry_run: request.dry_run,
    ..DeployResult::default()
  };
  let mut tx = state.db.begin().await?;
  let current: Vec<Uuid> = existing.values().copied().collect();
  hold_schedules(&mut tx, Scheduled::Checks(&current)).await?;
  configuration.apply(&mut tx, &access, &mut result).await?;
  let changed = store_all(&mut tx, &access, &validated, &mut result).await?;
  let pruned = if request.prune {
    prune(&mut tx, &access, &existing, &keys, &mut result.deleted).await?
  } else {
    Vec::new()
  };
  (result.routes, result.maintenance) = deploy_alerts::apply(&mut tx, &access, &alerting, request.prune).await?;

  within_plan(&state, &mut tx, access.org_id).await?;

  if !request.dry_run && !result.deleted.is_empty() {
    let count = result.deleted.len();
    let summary = format!(
      "This deploy deletes {count} {} and {} runs: {}.",
      if count == 1 { "check" } else { "checks" },
      if count == 1 { "its" } else { "their" },
      result.deleted.join(", ")
    );
    let plan = serde_json::to_value(&result).map_err(anyhow::Error::from)?;
    confirm::require(
      &state,
      &access,
      "deploy",
      &declared,
      plan,
      request.confirmation.as_deref(),
      &summary,
    )?;
  }

  if request.dry_run {
    tx.rollback().await?;
    return Ok(Json(result));
  }
  for id in changed.iter().chain(&pruned) {
    publish(
      &mut *tx,
      access.org_id,
      Some(project),
      EventKind::CheckUpdated,
      json!({ "checkId": id }),
    )
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "checks.deployed",
    &access.project_slug,
    json!({ "environment": request.environment, "created": result.created, "updated": result.updated,
            "deleted": result.deleted, "environments": result.environments, "variables": result.variables,
            "routes": result.routes, "maintenance": result.maintenance }),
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

/// Stores each validated check, sorting its key into the result, and
/// returns the ids of those that changed.
async fn store_all(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  validated: &[(String, Option<Uuid>, Validated)],
  result: &mut DeployResult,
) -> ApiResult<Vec<Uuid>> {
  let mut changed = Vec::new();
  for (key, current, valid) in validated {
    let (id, did_change) = store(tx, access, *current, Some(key), valid, FirstRun::Spread)
      .await
      .map_err(|error| ApiError::Unprocessable(format!("{key}: {error}")))?;
    match (current, did_change) {
      (None, _) => result.created.push(key.clone()),
      (Some(_), true) => result.updated.push(key.clone()),
      (Some(_), false) => result.unchanged.push(key.clone()),
    }
    if did_change {
      let delta = record_version(tx, id, access).await?;
      let (action, data) = match current {
        None => (
          "check.created",
          json!({ "name": valid.name, "key": key, "deploy": true }),
        ),
        Some(_) => (
          "check.updated",
          json!({ "name": valid.name, "key": key, "deploy": true, "changes": delta }),
        ),
      };
      audit::record(&mut **tx, access, action, id, data).await?;
      changed.push(id);
    }
  }
  Ok(changed)
}

/// Deletes the project's checks the declaration no longer names, with their
/// runs, adding each key to `deleted`.
async fn prune(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  access: &ProjectAccess,
  existing: &BTreeMap<String, Uuid>,
  keys: &BTreeSet<String>,
  deleted: &mut Vec<String>,
) -> ApiResult<Vec<Uuid>> {
  let mut pruned = Vec::new();
  for (key, id) in existing {
    if !keys.contains(key) {
      deleted.push(key.clone());
      pruned.push(*id);
      audit::record(
        &mut **tx,
        access,
        "check.deleted",
        id,
        json!({ "key": key, "deploy": true }),
      )
      .await?;
    }
  }
  crate::api::status::components::refuse_shown(tx, access.project_id, &pruned).await?;
  sqlx::query!("DELETE FROM runs WHERE check_id = ANY($1)", &pruned)
    .execute(&mut **tx)
    .await?;
  sqlx::query!("DELETE FROM checks WHERE id = ANY($1)", &pruned)
    .execute(&mut **tx)
    .await?;
  Ok(pruned)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ExportRequest {
  /// The checks of this environment, by name; without it, the checks that
  /// run in none.
  #[serde(default)]
  pub environment: Option<String>,
}

/// What `deploy` takes, without its options, and the project's slug, as a
/// declaration file names it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Declaration {
  pub project: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub environment: Option<String>,
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub variables: BTreeMap<String, String>,
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub secrets: BTreeMap<String, SecretReference>,
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub environments: BTreeMap<String, EnvironmentOverlay>,
  pub checks: Vec<DeployCheck>,
  #[serde(skip_serializing_if = "DeployAlerts::is_empty")]
  pub alerts: DeployAlerts,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub maintenance: Vec<DeployWindow>,
}

/// `Checkout API` becomes `checkout-api`, numbered when that is taken.
fn key_from_name(name: &str, taken: &BTreeSet<String>) -> String {
  key_from(name, "check", taken)
}

/// A key from `name`, or `fallback` for a name with no letters or digits.
pub(crate) fn key_from(name: &str, fallback: &str, taken: &BTreeSet<String>) -> String {
  let mut base = String::new();
  for c in name.chars() {
    if c.is_ascii_alphanumeric() {
      base.push(c.to_ascii_lowercase());
    } else if !base.is_empty() && !base.ends_with('-') {
      base.push('-');
    }
  }
  // Leaves room for a `-NN` suffix inside the 63 characters a key may have.
  base.truncate(58);
  let base = match base.trim_end_matches('-') {
    "" => fallback,
    trimmed => trimmed,
  };
  let mut key = base.to_owned();
  let mut n = 2;
  while taken.contains(&key) {
    key = format!("{base}-{n}");
    n += 1;
  }
  key
}

/// Export a declaration.
///
/// A project's checks in one environment exactly as `deploy` takes them,
/// with the project's variables and every environment's, alert routes and
/// maintenance windows, so what was built in the web app can move into a
/// repository. Exporting hands those checks
/// to code: a check without a key gets one derived from its name, and from
/// then on a deploy that leaves it out deletes it.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/export", tag = "checks", params(("org" = String, Path), ("project" = String, Path)),
  request_body = ExportRequest, responses((status = 200, body = Declaration)))]
async fn export(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<ExportRequest>,
) -> ApiResult<Json<Declaration>> {
  access.allow(ProjectAction::ChecksEdit)?;
  let project = access.project_id;
  let environment = match &request.environment {
    None => None,
    Some(name) => Some(
      sqlx::query_scalar!(
        "SELECT id FROM environments WHERE project_id = $1 AND name = $2",
        project,
        name
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or_else(|| {
        ApiError::invalid(
          "environment",
          format!("project {} has no environment {name}", access.project_slug),
        )
      })?,
    ),
  };
  let (variables, secrets, environments) = configuration_of(&state, project).await?;
  let mut tx = state.db.begin().await?;
  let rows = sqlx::query!(
    "SELECT id, name, key FROM checks WHERE project_id = $1 AND environment_id IS NOT DISTINCT FROM $2
     ORDER BY name, id FOR UPDATE",
    project,
    environment,
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut taken: BTreeSet<String> = rows.iter().filter_map(|row| row.key.clone()).collect();
  let mut adopted = Vec::new();
  for row in rows.iter().filter(|row| row.key.is_none()) {
    let key = key_from_name(&row.name, &taken);
    sqlx::query!("UPDATE checks SET key = $2 WHERE id = $1", row.id, key)
      .execute(&mut *tx)
      .await?;
    publish(
      &mut *tx,
      access.org_id,
      Some(project),
      EventKind::CheckUpdated,
      json!({ "checkId": row.id }),
    )
    .await?;
    taken.insert(key.clone());
    adopted.push(key);
  }
  let (alerts, maintenance, alerting) = deploy_alerts::export(&mut tx, &access).await?;
  if !adopted.is_empty() || !alerting.is_empty() {
    audit::record(
      &mut *tx,
      &access,
      "checks.exported",
      &access.project_slug,
      json!({ "environment": request.environment, "adopted": adopted, "alerting": alerting }),
    )
    .await?;
  }
  tx.commit().await?;

  let checks: Vec<_> = fetch_all(&state, &Within::one(project), &CheckFilter::default())
    .await?
    .into_iter()
    .filter(|check| check.environment_id == environment)
    .collect();
  let checks = declarations(&state, project, checks).await?;
  Ok(Json(Declaration {
    project: access.project_slug.clone(),
    environment: request.environment,
    variables,
    secrets,
    environments,
    checks,
    alerts,
    maintenance,
  }))
}

/// Checks as a declaration writes them: locations by slug and the tunnel by
/// name, so the file reads the same in every organization.
async fn declarations(
  state: &AppState,
  project: Uuid,
  checks: Vec<crate::api::checks::Check>,
) -> ApiResult<Vec<DeployCheck>> {
  let ids: Vec<Uuid> = checks.iter().flat_map(|c| c.locations.iter().copied()).collect();
  let slugs: BTreeMap<Uuid, String> = sqlx::query!("SELECT id, slug FROM locations WHERE id = ANY($1)", &ids)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.id, row.slug))
    .collect();
  let tunnels: BTreeMap<Uuid, String> = sqlx::query!("SELECT id, name FROM tunnels WHERE project_id = $1", project)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect();
  let number = |value: i32| u32::try_from(value).unwrap_or_default();
  let small = |value: i16| u8::try_from(value).unwrap_or_default();
  Ok(
    checks
      .into_iter()
      .map(|check| DeployCheck {
        key: check.deploy_key.unwrap_or_default(),
        name: check.name,
        config: check.config,
        variables: check.variables,
        enabled: check.enabled,
        interval_seconds: number(check.interval_seconds),
        timeout_ms: Some(number(check.timeout_ms)),
        retries: small(check.retries),
        degraded_ms: check.degraded_ms.map(number),
        failure_threshold: Some(small(check.failure_threshold)),
        recovery_threshold: Some(small(check.recovery_threshold)),
        policy: check.policy,
        severity: check.severity,
        tags: check.tags,
        runner_labels: check.runner_labels,
        locations: check.locations.iter().filter_map(|id| slugs.get(id).cloned()).collect(),
        tunnel: check.tunnel_id.and_then(|id| tunnels.get(&id).cloned()),
      })
      .collect(),
  )
}

/// The project's variables and every environment with its own, as a
/// declaration writes them. Secrets stay out: their values are never read
/// back.
async fn configuration_of(
  state: &AppState,
  project: Uuid,
) -> ApiResult<(
  BTreeMap<String, String>,
  BTreeMap<String, SecretReference>,
  BTreeMap<String, EnvironmentOverlay>,
)> {
  let mut variables = BTreeMap::new();
  let mut secrets = BTreeMap::new();
  let mut environments: BTreeMap<String, EnvironmentOverlay> =
    sqlx::query_scalar!("SELECT name FROM environments WHERE project_id = $1", project)
      .fetch_all(&state.db)
      .await?
      .into_iter()
      .map(|name| (name, EnvironmentOverlay::default()))
      .collect();
  // What a declaration writes back: plain values and store references. A
  // secret whose value ferricheck keeps stays out of the file.
  for row in sqlx::query!(
    r#"SELECT v.name, v.value, s.name AS "store?", v.reference, e.name AS "environment?"
       FROM variables v
       LEFT JOIN secret_stores s ON s.id = v.store_id
       LEFT JOIN environments e ON e.id = v.environment_id
       WHERE v.project_id = $1 AND (v.kind = 'plain' OR v.store_id IS NOT NULL)"#,
    project
  )
  .fetch_all(&state.db)
  .await?
  {
    let (variables, secrets) = match &row.environment {
      None => (&mut variables, &mut secrets),
      Some(environment) => {
        let overlay = environments.entry(environment.clone()).or_default();
        (&mut overlay.variables, &mut overlay.secrets)
      },
    };
    match (row.value, row.store, row.reference) {
      (Some(value), ..) => {
        variables.insert(row.name, value);
      },
      (None, Some(store), Some(reference)) => {
        secrets.insert(row.name, SecretReference { store, reference });
      },
      _ => {},
    }
  }
  Ok((variables, secrets, environments))
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeSet;

  use super::{key_from_name, valid_key};

  #[test]
  fn names_become_free_keys() {
    let mut taken = BTreeSet::new();
    assert_eq!(key_from_name("Checkout API (EU)", &taken), "checkout-api-eu");
    assert_eq!(key_from_name("¿Qué?", &taken), "qu");
    assert_eq!(key_from_name("--", &taken), "check");
    taken.insert("home".to_owned());
    taken.insert("home-2".to_owned());
    assert_eq!(key_from_name("Home", &taken), "home-3");
    let long = key_from_name(&"a".repeat(100), &taken);
    assert!(valid_key(&long) && long.len() == 58);
  }

  #[test]
  fn keys_are_slugs() {
    assert!(valid_key("checkout-api"));
    assert!(valid_key("a_1"));
    assert!(!valid_key("-x"));
    assert!(!valid_key("Upper"));
    assert!(!valid_key(""));
  }
}
