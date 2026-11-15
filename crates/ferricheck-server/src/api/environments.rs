//! A project's named environments, such as staging and production. Each
//! holds its own variable and secret values over the project's, and a check
//! targets one or none, so one script with `process.env.BASE_URL` monitors
//! staging and production as two checks.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::types::{Cursor, Page, ProjectFacet};
use crate::api::variables::{Scope, changed};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(update, delete))
    .routes(routes!(list_org))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Environment {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  /// Lowercase, as `deploy --environment` names it.
  pub name: String,
  /// Checks that run in it.
  pub checks: i64,
  /// Its own values, which override the project's for its checks.
  pub variables: i64,
  pub secrets: i64,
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

/// List environments.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/environments", tag = "environments", params(("org" = String, Path), ("project" = String, Path)),
  responses((status = 200, body = Page<Environment>)))]
async fn list(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<Environment>>> {
  let environments = sqlx::query_as!(
    Environment,
    r#"SELECT e.id, e.project_id, p.slug AS project_slug, e.name, e.created_at,
              (SELECT count(*) FROM checks c WHERE c.environment_id = e.id) AS "checks!",
              (SELECT count(*) FROM variables v WHERE v.environment_id = e.id AND v.kind = 'plain') AS "variables!",
              (SELECT count(*) FROM variables v WHERE v.environment_id = e.id AND v.kind = 'secret') AS "secrets!"
       FROM environments e JOIN projects p ON p.id = e.project_id
       WHERE e.project_id = $1
       ORDER BY e.name"#,
    access.project_id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::all(environments)))
}

/// List environments across projects.
///
/// The environments of every project the caller reaches, or of those
/// `project` names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/environments", tag = "environments", params(("org" = String, Path), Cursor, ProjectFacet),
  responses((status = 200, body = Page<Environment>)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<Environment>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Environment,
    r#"SELECT e.id, e.project_id, p.slug AS project_slug, e.name, e.created_at,
              (SELECT count(*) FROM checks c WHERE c.environment_id = e.id) AS "checks!",
              (SELECT count(*) FROM variables v WHERE v.environment_id = e.id AND v.kind = 'plain') AS "variables!",
              (SELECT count(*) FROM variables v WHERE v.environment_id = e.id AND v.kind = 'secret') AS "secrets!"
       FROM environments e JOIN projects p ON p.id = e.project_id
       WHERE ($4::uuid IS NULL OR p.org_id = $4) AND p.deleted_at IS NULL
         AND ($1::uuid[] IS NULL OR e.project_id = ANY($1)) AND e.id < $2
       ORDER BY e.id DESC LIMIT $3"#,
    within.projects(),
    cursor.before(),
    limit + 1,
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentInput {
  pub name: String,
}

/// Create an environment.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/environments", tag = "environments", params(("org" = String, Path), ("project" = String, Path)),
  request_body = EnvironmentInput, responses((status = 201, body = Environment)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<EnvironmentInput>,
) -> ApiResult<(StatusCode, Json<Environment>)> {
  access.allow(ProjectAction::ValuesEdit)?;
  let scope = Scope {
    project: Some(access.project_id),
    environment: None,
  };
  let name = name_of(&input.name)?;
  let mut tx = state.db.begin().await?;
  let environment = sqlx::query_as!(
    Environment,
    r#"INSERT INTO environments (org_id, project_id, name) VALUES ($1, $2, $3)
       RETURNING id, project_id, (SELECT slug FROM projects WHERE id = $2) AS "project_slug!", name, created_at,
                 0::bigint AS "checks!", 0::bigint AS "variables!", 0::bigint AS "secrets!""#,
    access.org_id,
    access.project_id,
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

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct EnvironmentRename {
  pub name: String,
}

/// Rename an environment.
///
/// Renames the environment. A declaration that deploys to it by its old
/// name creates a new one, so rename it there too.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{project}/environments/{id}", tag = "environments",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = EnvironmentRename, responses((status = 200, body = Environment)))]
async fn update(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<EnvironmentRename>,
) -> ApiResult<Json<Environment>> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ValuesEdit)?;
  let project = access.project_id;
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
       RETURNING e.id, e.project_id, (SELECT slug FROM projects WHERE id = e.project_id) AS "project_slug!", e.name,
                 e.created_at, (SELECT count(*) FROM checks c WHERE c.environment_id = e.id) AS "checks!",
                 (SELECT count(*) FROM variables v WHERE v.environment_id = e.id AND v.kind = 'plain') AS "variables!",
                 (SELECT count(*) FROM variables v WHERE v.environment_id = e.id AND v.kind = 'secret') AS "secrets!""#,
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

/// Delete an environment.
///
/// Deletes the environment with its variables. One that checks still run
/// in, or that a CI trust policy releases, is refused: they would quietly
/// lose its values.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/environments/{id}", tag = "environments",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409, description = "Checks run in it, or a trust policy releases it")))]
async fn delete(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ValuesEdit)?;
  let project = access.project_id;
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
  let policies = sqlx::query_scalar!(
    "SELECT p.name FROM trust_policy_environments t JOIN trust_policies p ON p.id = t.policy_id
     WHERE t.environment_id = $1 ORDER BY p.name",
    id
  )
  .fetch_all(&mut *tx)
  .await?;
  if !policies.is_empty() {
    return Err(ApiError::Conflict(format!(
      "the CI trust {} {} {name}'s values; take it out of {} first",
      if policies.len() == 1 { "policy" } else { "policies" },
      if policies.len() == 1 {
        format!("{} releases", policies[0])
      } else {
        format!("{} release", policies.join(", "))
      },
      if policies.len() == 1 { "it" } else { "them" },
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
