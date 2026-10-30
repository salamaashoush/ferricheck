//! A project's named environments, such as staging and production. Each
//! holds its own variable and secret values over the project's, and a check
//! targets one or none, so one script with `process.env.BASE_URL` monitors
//! staging and production as two checks.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::variables::{Scope, changed};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Environment {
  pub id: Uuid,
  pub project_id: Uuid,
  /// Lowercase, as `deploy --environment` names it.
  pub name: String,
  /// Checks that run in it.
  pub checks: i64,
  pub created_at: DateTime<Utc>,
}

/// `^[a-z0-9][a-z0-9_-]{0,62}$`, like a deploy key.
pub(crate) fn valid_name(name: &str) -> bool {
  let mut chars = name.chars();
  chars
    .next()
    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    && name.len() <= 63
    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn name_of(name: &str) -> ApiResult<String> {
  let name = name.trim().to_ascii_lowercase();
  if valid_name(&name) {
    Ok(name)
  } else {
    Err(ApiError::invalid(
      "name",
      "a name like staging: lowercase letters, digits, dashes and underscores",
    ))
  }
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/environments", tag = "environments", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Environment>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Environment>>> {
  let environments = sqlx::query_as!(
    Environment,
    r#"SELECT e.id, e.project_id, e.name, e.created_at,
              (SELECT count(*) FROM checks c WHERE c.environment_id = e.id) AS "checks!"
       FROM environments e
       WHERE e.org_id = $1 AND ($2::uuid[] IS NULL OR e.project_id = ANY($2))
       ORDER BY e.project_id, e.name"#,
    access.org_id,
    access.visible(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(environments))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentInput {
  pub project_id: Uuid,
  pub name: String,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/environments", tag = "environments", params(("org" = String, Path)),
  request_body = EnvironmentInput, responses((status = 201, body = Environment)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<EnvironmentInput>,
) -> ApiResult<(StatusCode, Json<Environment>)> {
  let scope = crate::api::variables::scope(&state, &access, Some(input.project_id), None).await?;
  let name = name_of(&input.name)?;
  let mut tx = state.db.begin().await?;
  let environment = sqlx::query_as!(
    Environment,
    r#"INSERT INTO environments (org_id, project_id, name) VALUES ($1, $2, $3)
       RETURNING id, project_id, name, created_at, 0::bigint AS "checks!""#,
    access.org_id,
    input.project_id,
    name,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "environment.created",
    &environment.name,
    json!({ "projectId": environment.project_id, "environmentId": environment.id }),
  )
  .await?;
  changed(&mut *tx, access.org_id, scope).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(environment)))
}

/// The project of an environment of the caller's organization, once the
/// caller is an admin there.
async fn environment_project(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<Uuid> {
  let project = sqlx::query_scalar!(
    "SELECT project_id FROM environments WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("environment"))?;
  access.allow(project, ProjectAction::ValuesEdit, "environment")?;
  Ok(project)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct EnvironmentRename {
  pub name: String,
}

/// Renames the environment. A declaration that deploys to it by its old
/// name creates a new one, so rename it there too.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/environments/{id}", tag = "environments",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = EnvironmentRename, responses((status = 200, body = Environment)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<EnvironmentRename>,
) -> ApiResult<Json<Environment>> {
  let (_, id) = path;
  let project = environment_project(&state, &access, id).await?;
  let name = name_of(&input.name)?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query_scalar!(
    "SELECT name FROM environments WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    project
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("environment"))?;
  let environment = sqlx::query_as!(
    Environment,
    r#"UPDATE environments e SET name = $3 WHERE e.id = $1 AND e.project_id = $2
       RETURNING e.id, e.project_id, e.name, e.created_at,
                 (SELECT count(*) FROM checks c WHERE c.environment_id = e.id) AS "checks!""#,
    id,
    project,
    name,
  )
  .fetch_one(&mut *tx)
  .await?;
  if before != environment.name {
    audit::record(
      &mut *tx,
      &access,
      "environment.updated",
      &environment.name,
      json!({ "projectId": project, "environmentId": id, "changes": audit::diff(&json!({ "name": before }), &json!({ "name": environment.name })) }),
    )
    .await?;
    let scope = Scope {
      project: Some(project),
      environment: Some(id),
    };
    changed(&mut *tx, access.org_id, scope).await?;
  }
  tx.commit().await?;
  Ok(Json(environment))
}

/// Deletes the environment with its variables and secrets. One that checks
/// still run in is refused: they would quietly lose its values.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/environments/{id}", tag = "environments",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409, description = "Checks still run in it")))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  let project = environment_project(&state, &access, id).await?;
  let mut tx = state.db.begin().await?;
  let name = sqlx::query_scalar!(
    "SELECT name FROM environments WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    project
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("environment"))?;
  let checks = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM checks WHERE environment_id = $1"#, id)
    .fetch_one(&mut *tx)
    .await?;
  if checks > 0 {
    return Err(ApiError::Conflict(format!(
      "{checks} {} in {name}; move {} to another environment or delete {} first",
      if checks == 1 { "check runs" } else { "checks run" },
      if checks == 1 { "it" } else { "them" },
      if checks == 1 { "it" } else { "them" },
    )));
  }
  sqlx::query!("DELETE FROM environments WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "environment.deleted",
    &name,
    json!({ "projectId": project, "environmentId": id }),
  )
  .await?;
  let scope = Scope {
    project: Some(project),
    environment: None,
  };
  changed(&mut *tx, access.org_id, scope).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use super::valid_name;

  #[test]
  fn names_are_slugs() {
    assert!(valid_name("staging"));
    assert!(valid_name("eu-prod_2"));
    assert!(!valid_name("Staging"));
    assert!(!valid_name("-x"));
    assert!(!valid_name(""));
  }
}
