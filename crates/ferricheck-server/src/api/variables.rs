//! Variables: values checks read exactly like secrets (`{{NAME}}`,
//! `process.env.NAME`), kept and shown in clear and never redacted. Both
//! live at the organization, a project or one of its environments, and a
//! check reads each name from the most specific place that defines it: its
//! own values, its environment, its project, the organization.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::reserved_env_name;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgAction, ProjectAction};
use crate::api::audit;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
}

/// The largest value a secret or variable holds.
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
/// The most values one check, project or environment declares at once.
pub const MAX_VALUES: usize = 100;

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Variable {
  pub id: Uuid,
  pub name: String,
  pub value: String,
  /// `null`: shared by every project.
  pub project_id: Option<Uuid>,
  /// Set: only checks running in this environment of the project read it,
  /// over the project's own value.
  pub environment_id: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

/// Where a secret or variable is defined: the organization (neither), a
/// project, or one of the project's environments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
  pub project: Option<Uuid>,
  pub environment: Option<Uuid>,
}

/// Values at a project or one of its environments are that project's admins'
/// to manage; shared ones are the organization's.
pub(crate) fn manage(access: &OrgAccess, project: Option<Uuid>, missing: &'static str) -> ApiResult<()> {
  match project {
    Some(project) => access.allow(project, ProjectAction::ValuesEdit, missing),
    None => access.require(OrgAction::ValuesEdit),
  }
}

/// The scope a request names, once the caller may manage it. An environment
/// implies its project, so a request may name the environment alone.
pub(crate) async fn scope(
  state: &AppState,
  access: &OrgAccess,
  project: Option<Uuid>,
  environment: Option<Uuid>,
) -> ApiResult<Scope> {
  let project = match environment {
    Some(environment) => {
      let owner = sqlx::query_scalar!(
        "SELECT project_id FROM environments WHERE id = $1 AND org_id = $2",
        environment,
        access.org_id
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or_else(|| ApiError::invalid("environmentId", "unknown environment"))?;
      if project.is_some_and(|project| project != owner) {
        return Err(ApiError::invalid(
          "environmentId",
          "the environment belongs to another project",
        ));
      }
      Some(owner)
    },
    None => project,
  };
  if let Some(project) = project {
    let owned = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2) AS "e!""#,
      project,
      access.org_id
    )
    .fetch_one(&state.db)
    .await?;
    if !owned {
      return Err(ApiError::Unprocessable("unknown project".to_owned()));
    }
  }
  manage(access, project, "project").map_err(|error| match error {
    ApiError::NotFound(_) => ApiError::Unprocessable("unknown project".to_owned()),
    other => other,
  })?;
  Ok(Scope { project, environment })
}

/// `UPPER_SNAKE_CASE`, as the schema holds names to.
pub(crate) fn valid_name(name: &str) -> bool {
  let mut chars = name.chars();
  chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
    && name.len() <= 64
    && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Names and sizes of values declared together: a check's own, or a
/// project's or environment's in a deploy.
pub(crate) fn validate_values(field: &str, values: &BTreeMap<String, String>) -> ApiResult<()> {
  if values.len() > MAX_VALUES {
    return Err(ApiError::invalid(field, format!("at most {MAX_VALUES} variables")));
  }
  if let Some(name) = values.keys().find(|name| !valid_name(name)) {
    return Err(ApiError::invalid(
      field,
      format!("`{name}` must be a name like BASE_URL: capitals, digits and underscores"),
    ));
  }
  if let Some(name) = values.keys().find(|name| reserved_env_name(name)) {
    return Err(reserved(field, name));
  }
  if let Some((name, _)) = values.iter().find(|(_, value)| value.len() > MAX_VALUE_BYTES) {
    return Err(ApiError::invalid(
      field,
      format!("the value of `{name}` is larger than {MAX_VALUE_BYTES} bytes"),
    ));
  }
  Ok(())
}

/// Holds `name` in the organization until the transaction ends, then refuses
/// it at `scope` when the other kind already has it there: a name is a
/// secret or a variable at one scope, never both. The lock makes two
/// replicas creating one of each wait for each other.
/// The error for a name the runner keeps for itself.
pub(crate) fn reserved(field: &str, name: &str) -> ApiError {
  ApiError::invalid(
    field,
    format!("`{name}` is reserved: the runner's browser reads it as its own setting; choose another name"),
  )
}

pub(crate) async fn claim_name(
  tx: &mut Transaction<'_, Postgres>,
  org: Uuid,
  scope: Scope,
  name: &str,
  secret: bool,
) -> ApiResult<()> {
  if reserved_env_name(name) {
    return Err(reserved("name", name));
  }
  sqlx::query_scalar!(
    r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended($1, 0))"#,
    format!("values:{org}:{name}"),
  )
  .fetch_one(&mut **tx)
  .await?;
  let taken = if secret {
    sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM variables WHERE org_id = $1 AND name = $2
           AND project_id IS NOT DISTINCT FROM $3 AND environment_id IS NOT DISTINCT FROM $4) AS "e!""#,
      org,
      name,
      scope.project,
      scope.environment,
    )
    .fetch_one(&mut **tx)
    .await?
  } else {
    sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM secrets WHERE org_id = $1 AND name = $2
           AND project_id IS NOT DISTINCT FROM $3 AND environment_id IS NOT DISTINCT FROM $4) AS "e!""#,
      org,
      name,
      scope.project,
      scope.environment,
    )
    .fetch_one(&mut **tx)
    .await?
  };
  if taken {
    let (this, other) = if secret {
      ("secret", "variable")
    } else {
      ("variable", "secret")
    };
    return Err(ApiError::conflict_on(
      "name",
      format!("`{name}` is already a {other} here; make it a {this} at another scope or delete the {other} first"),
    ));
  }
  Ok(())
}

/// What a check reads for one name, from the most specific scope defining it.
pub struct Resolved {
  pub name: String,
  pub secret: bool,
  /// A variable's value.
  pub value: Option<String>,
  /// A secret's sealed value, opened only for a job that references it.
  pub ciphertext: Option<Vec<u8>>,
}

/// Every secret and variable a check in `project` and `environment` can
/// read, each name taken from the most specific scope that defines it.
pub async fn resolve<'e, E>(
  executor: E,
  org: Uuid,
  project: Option<Uuid>,
  environment: Option<Uuid>,
) -> sqlx::Result<Vec<Resolved>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  sqlx::query_as!(
    Resolved,
    r#"SELECT DISTINCT ON (name) name AS "name!", secret AS "secret!", value, ciphertext FROM (
         SELECT name, true AS secret, NULL::text AS value, ciphertext, project_id, environment_id FROM secrets
         WHERE org_id = $1 AND (project_id IS NULL OR project_id = $2)
           AND (environment_id IS NULL OR environment_id = $3)
         UNION ALL
         SELECT name, false, value, NULL::bytea, project_id, environment_id FROM variables
         WHERE org_id = $1 AND (project_id IS NULL OR project_id = $2)
           AND (environment_id IS NULL OR environment_id = $3)
       ) scoped
       ORDER BY name, environment_id NULLS LAST, project_id NULLS LAST"#,
    org,
    project,
    environment,
  )
  .fetch_all(executor)
  .await
}

/// Sets a variable to `value`, creating it when missing. Returns whether it
/// changed: `Some(true)` created, `Some(false)` updated, `None` already so.
pub(crate) async fn set(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  scope: Scope,
  name: &str,
  value: &str,
  data: serde_json::Value,
) -> ApiResult<Option<bool>> {
  claim_name(tx, access.org_id, scope, name, false).await?;
  let before = sqlx::query_scalar!(
    "SELECT value FROM variables WHERE org_id = $1 AND name = $2
       AND project_id IS NOT DISTINCT FROM $3 AND environment_id IS NOT DISTINCT FROM $4 FOR UPDATE",
    access.org_id,
    name,
    scope.project,
    scope.environment,
  )
  .fetch_optional(&mut **tx)
  .await?;
  let created = match before.as_deref() {
    Some(current) if current == value => return Ok(None),
    Some(_) => {
      sqlx::query!(
        "UPDATE variables SET value = $5, updated_at = now() WHERE org_id = $1 AND name = $2
           AND project_id IS NOT DISTINCT FROM $3 AND environment_id IS NOT DISTINCT FROM $4",
        access.org_id,
        name,
        scope.project,
        scope.environment,
        value,
      )
      .execute(&mut **tx)
      .await?;
      false
    },
    None => {
      sqlx::query!(
        "INSERT INTO variables (org_id, project_id, environment_id, name, value) VALUES ($1, $2, $3, $4, $5)",
        access.org_id,
        scope.project,
        scope.environment,
        name,
        value,
      )
      .execute(&mut **tx)
      .await?;
      true
    },
  };
  let mut data = data;
  data["projectId"] = json!(scope.project);
  data["environmentId"] = json!(scope.environment);
  data["changes"] = audit::diff(&json!({ "value": before }), &json!({ "value": value }));
  let action = if created {
    "variable.created"
  } else {
    "variable.updated"
  };
  audit::record(&mut **tx, access, action, name, data).await?;
  changed(&mut **tx, access.org_id, scope).await?;
  Ok(Some(created))
}

/// Tells the web app the values or environments of a scope changed.
pub(crate) async fn changed<'e, E>(executor: E, org: Uuid, scope: Scope) -> sqlx::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  publish(
    executor,
    org,
    "config.updated",
    json!({ "projectId": scope.project, "environmentId": scope.environment }),
  )
  .await
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/variables", tag = "variables", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Variable>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Variable>>> {
  let variables = sqlx::query_as!(
    Variable,
    "SELECT id, name, value, project_id, environment_id, created_at, updated_at FROM variables
     WHERE org_id = $1 AND ($2::uuid[] IS NULL OR project_id IS NULL OR project_id = ANY($2))
     ORDER BY name, project_id NULLS FIRST, environment_id NULLS FIRST",
    access.org_id,
    access.visible(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(variables))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VariableInput {
  /// `UPPER_SNAKE_CASE`.
  pub name: String,
  pub value: String,
  pub project_id: Option<Uuid>,
  /// An environment of the project; the project may then be left out.
  pub environment_id: Option<Uuid>,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/variables", tag = "variables", params(("org" = String, Path)),
  request_body = VariableInput, responses((status = 201, body = Variable)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<VariableInput>,
) -> ApiResult<(StatusCode, Json<Variable>)> {
  let scope = scope(&state, &access, input.project_id, input.environment_id).await?;
  let name = input.name.trim().to_owned();
  if !valid_name(&name) {
    return Err(ApiError::invalid(
      "name",
      "a name like BASE_URL: capitals, digits and underscores",
    ));
  }
  if input.value.len() > MAX_VALUE_BYTES {
    return Err(ApiError::invalid("value", "a variable is at most 16 KiB"));
  }
  let mut tx = state.db.begin().await?;
  claim_name(&mut tx, access.org_id, scope, &name, false).await?;
  let variable = sqlx::query_as!(
    Variable,
    "INSERT INTO variables (org_id, project_id, environment_id, name, value) VALUES ($1, $2, $3, $4, $5)
     RETURNING id, name, value, project_id, environment_id, created_at, updated_at",
    access.org_id,
    scope.project,
    scope.environment,
    name,
    input.value,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "variable.created",
    &variable.name,
    json!({ "projectId": scope.project, "environmentId": scope.environment, "value": variable.value }),
  )
  .await?;
  changed(&mut *tx, access.org_id, scope).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(variable)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct VariableValue {
  pub value: String,
}

/// The scope of a variable of the caller's organization, once the caller
/// may manage it.
async fn variable_scope(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Scope> {
  let row = sqlx::query!(
    "SELECT project_id, environment_id FROM variables WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("variable"))?;
  manage(access, row.project_id, "variable")?;
  Ok(Scope {
    project: row.project_id,
    environment: row.environment_id,
  })
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = VariableValue, responses((status = 200, body = Variable)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<VariableValue>,
) -> ApiResult<Json<Variable>> {
  let (_, id) = path;
  let scope = variable_scope(&state, &access, id).await?;
  if input.value.len() > MAX_VALUE_BYTES {
    return Err(ApiError::invalid("value", "a variable is at most 16 KiB"));
  }
  let mut tx = state.db.begin().await?;
  let before = sqlx::query_scalar!(
    "SELECT value FROM variables WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 FOR UPDATE",
    id,
    access.org_id,
    scope.project,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("variable"))?;
  let variable = sqlx::query_as!(
    Variable,
    "UPDATE variables SET value = $3, updated_at = now() WHERE id = $1 AND org_id = $2
     RETURNING id, name, value, project_id, environment_id, created_at, updated_at",
    id,
    access.org_id,
    input.value,
  )
  .fetch_one(&mut *tx)
  .await?;
  if before != variable.value {
    audit::record(
      &mut *tx,
      &access,
      "variable.updated",
      &variable.name,
      json!({
        "projectId": scope.project,
        "environmentId": scope.environment,
        "changes": audit::diff(&json!({ "value": before }), &json!({ "value": variable.value })),
      }),
    )
    .await?;
    changed(&mut *tx, access.org_id, scope).await?;
  }
  tx.commit().await?;
  Ok(Json(variable))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/variables/{id}", tag = "variables",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let scope = variable_scope(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let removed = sqlx::query!(
    "DELETE FROM variables WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 RETURNING name, value",
    id,
    access.org_id,
    scope.project,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("variable"))?;
  audit::record(
    &mut *tx,
    &access,
    "variable.deleted",
    &removed.name,
    json!({ "projectId": scope.project, "environmentId": scope.environment, "value": removed.value }),
  )
  .await?;
  changed(&mut *tx, access.org_id, scope).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use super::{valid_name, validate_values};

  #[test]
  fn names_are_upper_snake_case() {
    assert!(valid_name("BASE_URL"));
    assert!(valid_name("_X1"));
    assert!(!valid_name("base_url"));
    assert!(!valid_name("1X"));
    assert!(!valid_name(""));
    assert!(!valid_name(&"A".repeat(65)));
  }

  #[test]
  fn declared_values_are_named_and_bounded() {
    let mut values = BTreeMap::from([("BASE_URL".to_owned(), "https://example.com".to_owned())]);
    assert!(validate_values("variables", &values).is_ok());
    values.insert("base".to_owned(), "x".to_owned());
    assert!(validate_values("variables", &values).is_err());
    let big = BTreeMap::from([("BIG".to_owned(), "x".repeat(super::MAX_VALUE_BYTES + 1))]);
    assert!(validate_values("variables", &big).is_err());
  }
}
