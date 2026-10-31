//! Alert routes: which incidents go to a channel or start an escalation
//! policy. A project's routes cover its checks; the organization's cover
//! every project's, and each project lists them after its own. Channels and
//! escalation policies stay the organization's either way. The
//! organization's list holds its own and every reached project's, as the
//! other organization sections do.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::checks::normalize_tags;
use crate::api::owner::Owner;
use crate::api::types::ProjectFacet;
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_routes, create_route))
    .routes(routes!(get_route, update_route, delete_route))
    .routes(routes!(list_project_routes, create_project_route))
    .routes(routes!(get_project_route, update_project_route, delete_project_route))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Route {
  pub id: Uuid,
  /// The project whose checks it covers; `null` for the organization's,
  /// which cover every project's.
  pub project_id: Option<Uuid>,
  pub project_slug: Option<String>,
  /// Exactly one of channel and policy is set.
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  /// One check of the project. With neither it nor `tags`, the route
  /// covers every check it reaches.
  pub check_id: Option<Uuid>,
  /// Checks carrying any of these.
  pub tags: Vec<String>,
  /// Any of `opened`, `acknowledged`, `resolved`.
  pub events: Vec<String>,
  /// Repeats the alert this often while the incident stays open and
  /// unacknowledged.
  pub remind_minutes: Option<i32>,
  /// The key of a route a deploy file declares: the next deploy replaces
  /// it, or removes it once the file no longer does.
  pub key: Option<String>,
  pub created_at: DateTime<Utc>,
}

pub(crate) fn route_data(route: &Route) -> serde_json::Value {
  json!({ "channelId": route.channel_id, "policyId": route.policy_id, "checkId": route.check_id,
          "tags": route.tags, "events": route.events, "remindMinutes": route.remind_minutes, "key": route.key })
}

/// The routes of the organization, or of a project with the organization's
/// after them, which cover it too.
pub(crate) async fn routes(
  state: &AppState,
  org: Uuid,
  project: Option<Uuid>,
  id: Option<Uuid>,
) -> ApiResult<Vec<Route>> {
  Ok(
    sqlx::query_as!(
      Route,
      r#"SELECT r.id, r.project_id, p.slug AS "project_slug?", r.channel_id, r.policy_id, r.check_id, r.tags,
                r.events, r.remind_minutes, r.key, r.created_at
         FROM alert_routes r LEFT JOIN projects p ON p.id = r.project_id
         WHERE r.org_id = $1 AND (r.project_id IS NULL OR r.project_id = $2) AND ($3::uuid IS NULL OR r.id = $3)
         ORDER BY r.project_id IS NULL, r.created_at, r.id"#,
      org,
      project,
      id,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

async fn own(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<Route> {
  routes(state, owner.org().org_id, owner.project(), Some(id))
    .await?
    .pop()
    .filter(|route| route.project_id == owner.project())
    .ok_or(ApiError::NotFound("route"))
}

/// The organization's own routes, covering every project, then the routes
/// of every project the caller reaches, or of those `project` names.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path), ProjectFacet),
  responses((status = 200, body = Vec<Route>)))]
async fn list_routes(
  State(state): State<AppState>,
  access: OrgAccess,
  axum_extra::extract::Query(facet): axum_extra::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Vec<Route>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(
    sqlx::query_as!(
      Route,
      r#"SELECT r.id, r.project_id, p.slug AS "project_slug?", r.channel_id, r.policy_id, r.check_id, r.tags,
                r.events, r.remind_minutes, r.key, r.created_at
         FROM alert_routes r LEFT JOIN projects p ON p.id = r.project_id
         WHERE r.org_id = $1
           AND (r.project_id IS NULL
                OR (p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR r.project_id = ANY($2))))
         ORDER BY r.project_id IS NOT NULL, p.slug, r.created_at, r.id"#,
      access.org_id,
      within.projects(),
    )
    .fetch_all(&state.db)
    .await?,
  ))
}

/// The project's routes, then the organization's, which cover it too.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Vec<Route>)))]
async fn list_project_routes(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Vec<Route>>> {
  Ok(Json(
    routes(&state, access.org_id, Some(access.project_id), None).await?,
  ))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Route)))]
async fn get_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Route>> {
  Ok(Json(own(&state, Owner::Org(&access), path.1).await?))
}

/// One of the project's routes.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Route)))]
async fn get_project_route(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Route>> {
  Ok(Json(own(&state, Owner::Project(&access), path.2).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RouteInput {
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  /// One of the project's checks; only a project's route names one.
  pub check_id: Option<Uuid>,
  /// Narrows the route to checks carrying any of these; not beside `checkId`.
  #[serde(default)]
  pub tags: Vec<String>,
  /// Defaults to `opened` and `resolved`.
  pub events: Option<Vec<String>>,
  pub remind_minutes: Option<u32>,
}

/// A route as stored, once it names only what its owner holds.
pub(crate) struct ValidRoute {
  pub tags: Vec<String>,
  pub events: Vec<String>,
  pub remind_minutes: Option<i32>,
}

pub(crate) async fn check_route(state: &AppState, owner: Owner<'_>, input: &RouteInput) -> ApiResult<ValidRoute> {
  if input.channel_id.is_some() == input.policy_id.is_some() {
    return Err(ApiError::invalid(
      "channelId",
      "send to a channel or to an escalation policy",
    ));
  }
  let tags = normalize_tags(&input.tags)?;
  if input.check_id.is_some() && owner.project().is_none() {
    return Err(ApiError::invalid(
      "checkId",
      "a route for one check is its project's: add it to the project's routes",
    ));
  }
  if input.check_id.is_some() && !tags.is_empty() {
    return Err(ApiError::Unprocessable(
      "route one check or the checks with some tags, not both".to_owned(),
    ));
  }
  let events = input
    .events
    .clone()
    .unwrap_or_else(|| vec!["opened".to_owned(), "resolved".to_owned()]);
  if events.is_empty()
    || events
      .iter()
      .any(|e| !matches!(e.as_str(), "opened" | "acknowledged" | "resolved"))
  {
    return Err(ApiError::invalid(
      "events",
      "events are opened, acknowledged and resolved",
    ));
  }
  let opened = events.iter().any(|e| e == "opened");
  if input.policy_id.is_some() && !opened {
    return Err(ApiError::invalid(
      "events",
      "an escalation policy starts when an incident opens",
    ));
  }
  let remind_minutes = match input.remind_minutes {
    Some(minutes) if !(5..=1440).contains(&minutes) => {
      return Err(ApiError::invalid("remindMinutes", "between 5 and 1440 minutes"));
    },
    Some(_) if !opened => {
      return Err(ApiError::invalid(
        "remindMinutes",
        "reminders repeat the opened alert, so the route must send it",
      ));
    },
    minutes => minutes.and_then(|m| i32::try_from(m).ok()),
  };
  let found = sqlx::query!(
    r#"SELECT ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM alert_channels WHERE id = $1 AND org_id = $4)) AS "channel!",
              ($2::uuid IS NULL OR EXISTS (SELECT 1 FROM escalation_policies WHERE id = $2 AND org_id = $4)) AS "policy!",
              ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM checks WHERE id = $3 AND project_id = $5)) AS "check!""#,
    input.channel_id,
    input.policy_id,
    input.check_id,
    owner.org().org_id,
    owner.project(),
  )
  .fetch_one(&state.db)
  .await?;
  if !found.channel {
    return Err(ApiError::invalid("channelId", "unknown channel"));
  }
  if !found.policy {
    return Err(ApiError::invalid("policyId", "unknown escalation policy"));
  }
  if !found.check {
    return Err(ApiError::invalid("checkId", "unknown check"));
  }
  Ok(ValidRoute {
    tags,
    events,
    remind_minutes,
  })
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path)),
  request_body = RouteInput, responses((status = 201, body = Route)))]
async fn create_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<RouteInput>,
) -> ApiResult<(StatusCode, Json<Route>)> {
  create_at(&state, Owner::Org(&access), input).await
}

/// A route of the project, covering its checks.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path)), request_body = RouteInput,
  responses((status = 201, body = Route)))]
async fn create_project_route(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<RouteInput>,
) -> ApiResult<(StatusCode, Json<Route>)> {
  create_at(&state, Owner::Project(&access), input).await
}

async fn create_at(state: &AppState, owner: Owner<'_>, input: RouteInput) -> ApiResult<(StatusCode, Json<Route>)> {
  owner.manage()?;
  let valid = check_route(state, owner, &input).await?;
  let mut tx = state.db.begin().await?;
  let route = insert(&mut tx, owner, &input, &valid, None).await?;
  owner
    .record(&mut *tx, "alert_route.created", route.id, route_data(&route))
    .await?;
  owner.changed(&mut *tx).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(route)))
}

pub(crate) async fn insert(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  owner: Owner<'_>,
  input: &RouteInput,
  valid: &ValidRoute,
  key: Option<&str>,
) -> sqlx::Result<Route> {
  sqlx::query_as!(
    Route,
    "INSERT INTO alert_routes (org_id, project_id, channel_id, policy_id, check_id, tags, events, remind_minutes, key)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
     RETURNING id, project_id, (SELECT slug FROM projects WHERE id = project_id) AS project_slug, channel_id,
               policy_id, check_id, tags, events, remind_minutes, key, created_at",
    owner.org().org_id,
    owner.project(),
    input.channel_id,
    input.policy_id,
    input.check_id,
    &valid.tags,
    &valid.events,
    valid.remind_minutes,
    key,
  )
  .fetch_one(&mut **tx)
  .await
}

/// Replaces where a route sends and what it covers, keeping its key. Open
/// incidents keep the escalation they started with until they are
/// acknowledged or resolved.
pub(crate) async fn replace(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  owner: Owner<'_>,
  id: Uuid,
  input: &RouteInput,
  valid: &ValidRoute,
) -> sqlx::Result<Option<Route>> {
  sqlx::query_as!(
    Route,
    "UPDATE alert_routes SET channel_id = $4, policy_id = $5, check_id = $6, tags = $7, events = $8, remind_minutes = $9
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3
     RETURNING id, project_id, (SELECT slug FROM projects WHERE id = project_id) AS project_slug, channel_id,
               policy_id, check_id, tags, events, remind_minutes, key, created_at",
    id,
    owner.org().org_id,
    owner.project(),
    input.channel_id,
    input.policy_id,
    input.check_id,
    &valid.tags,
    &valid.events,
    valid.remind_minutes,
  )
  .fetch_optional(&mut **tx)
  .await
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = RouteInput, responses((status = 200, body = Route)))]
async fn update_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<RouteInput>,
) -> ApiResult<Json<Route>> {
  update_at(&state, Owner::Org(&access), path.1, input).await
}

/// Replaces where one of the project's routes sends and what it covers.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), request_body = RouteInput,
  responses((status = 200, body = Route)))]
async fn update_project_route(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Json(input): Json<RouteInput>,
) -> ApiResult<Json<Route>> {
  update_at(&state, Owner::Project(&access), path.2, input).await
}

async fn update_at(state: &AppState, owner: Owner<'_>, id: Uuid, input: RouteInput) -> ApiResult<Json<Route>> {
  owner.manage()?;
  let valid = check_route(state, owner, &input).await?;
  let mut tx = state.db.begin().await?;
  let route = replace(&mut tx, owner, id, &input, &valid)
    .await?
    .ok_or(ApiError::NotFound("route"))?;
  owner
    .record(&mut *tx, "alert_route.updated", route.id, route_data(&route))
    .await?;
  owner.changed(&mut *tx).await?;
  tx.commit().await?;
  Ok(Json(route))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  delete_at(&state, Owner::Org(&access), path.1).await
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_project_route(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  delete_at(&state, Owner::Project(&access), path.2).await
}

async fn delete_at(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<StatusCode> {
  owner.manage()?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM alert_routes WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3",
    id,
    owner.org().org_id,
    owner.project(),
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("route"));
  }
  owner.record(&mut *tx, "alert_route.deleted", id, json!({})).await?;
  owner.changed(&mut *tx).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
