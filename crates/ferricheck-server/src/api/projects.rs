use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::api::types::{non_empty, slugify};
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
pub struct Project {
  pub id: Uuid,
  pub slug: String,
  pub name: String,
  pub checks: i64,
  pub failing: i64,
  pub created_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects", tag = "projects", params(("org" = String, Path)),
  responses((status = 200, body = Vec<Project>)))]
async fn list(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Vec<Project>>> {
  let projects = sqlx::query_as!(
    Project,
    r#"SELECT p.id, p.slug, p.name, p.created_at,
              (SELECT count(*) FROM checks c WHERE c.project_id = p.id) AS "checks!",
              (SELECT count(*) FROM incidents i JOIN checks c ON c.id = i.check_id
               WHERE c.project_id = p.id AND i.status <> 'resolved') AS "failing!"
       FROM projects p WHERE p.org_id = $1 AND ($2::uuid[] IS NULL OR p.id = ANY($2)) ORDER BY p.name"#,
    access.org_id,
    access.visible(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(projects))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ProjectInput {
  pub name: String,
  pub slug: Option<String>,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects", tag = "projects", params(("org" = String, Path)),
  request_body = ProjectInput, responses((status = 201, body = Project)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(body): Json<ProjectInput>,
) -> ApiResult<(StatusCode, Json<Project>)> {
  access.require(Role::Admin)?;
  let name = non_empty("name", &body.name, 80)?;
  let slug = slugify(body.slug.as_deref().unwrap_or(&name));
  if slug.is_empty() {
    return Err(match body.slug {
      Some(_) => ApiError::invalid("slug", "the slug needs a letter or digit"),
      None => ApiError::invalid("name", "the name needs a letter or digit"),
    });
  }
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    "INSERT INTO projects (org_id, slug, name) VALUES ($1, $2, $3) RETURNING id, created_at",
    access.org_id,
    slug,
    name
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match body.slug {
    Some(_) => ApiError::from(error),
    None => ApiError::from(error).derived("slug", "name", || {
      format!("another project's name already makes the slug `{slug}`; choose another name")
    }),
  })?;
  audit::record(&mut *tx, &access, "project.created", &slug, json!({ "name": name })).await?;
  tx.commit().await?;
  Ok((
    StatusCode::CREATED,
    Json(Project {
      id: row.id,
      slug,
      name,
      checks: 0,
      failing: 0,
      created_at: row.created_at,
    }),
  ))
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/projects/{id}", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ProjectInput, responses((status = 204)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<ProjectInput>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require_in(id, Role::Admin, "project")?;
  let name = non_empty("name", &body.name, 80)?;
  let slug = body.slug.as_deref().map(slugify);
  let mut tx = state.db.begin().await?;
  let updated = sqlx::query!(
    "UPDATE projects SET name = $3, slug = coalesce($4, slug) WHERE id = $1 AND org_id = $2",
    id,
    access.org_id,
    name,
    slug
  )
  .execute(&mut *tx)
  .await?;
  if updated.rows_affected() == 0 {
    return Err(ApiError::NotFound("project"));
  }
  audit::record(&mut *tx, &access, "project.updated", id, json!({ "name": name })).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Deletes the project's checks with it.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{id}", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(Role::Admin)?;
  let mut tx = state.db.begin().await?;
  let remaining = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM projects WHERE org_id = $1"#,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if remaining <= 1 {
    return Err(ApiError::Conflict(
      "an organization keeps at least one project".to_owned(),
    ));
  }
  sqlx::query!(
    "DELETE FROM runs WHERE check_id IN (SELECT id FROM checks WHERE project_id = $1 AND org_id = $2)",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  let deleted = sqlx::query!("DELETE FROM projects WHERE id = $1 AND org_id = $2", id, access.org_id)
    .execute(&mut *tx)
    .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("project"));
  }
  audit::record(&mut *tx, &access, "project.deleted", id, json!({})).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
