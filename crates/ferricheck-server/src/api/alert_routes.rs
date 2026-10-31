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
  /// The channel's or the policy's name, readable by anyone who reads the
  /// route.
  pub target_name: String,
  /// One check of the project. With neither it nor `tags`, the route
  /// covers every check it reaches.
  pub check_id: Option<Uuid>,
  /// Checks carrying any of these.
  pub tags: Vec<String>,
  /// Any of `opened`, `acknowledged`, `resolved`.
  pub events: Vec<String>,
  /// The key of a route a deploy file declares: the next deploy replaces
  /// it, or removes it once the file no longer does.
  pub key: Option<String>,
  pub created_at: DateTime<Utc>,
}

pub(crate) fn route_data(route: &Route) -> serde_json::Value {
  json!({ "channelId": route.channel_id, "policyId": route.policy_id, "checkId": route.check_id,
          "tags": route.tags, "events": route.events, "key": route.key })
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
      r#"SELECT r.id, r.project_id, p.slug AS "project_slug?", r.channel_id, r.policy_id,
                coalesce(ch.name, ep.name) AS "target_name!", r.check_id, r.tags, r.events, r.key, r.created_at
         FROM alert_routes r LEFT JOIN projects p ON p.id = r.project_id
         LEFT JOIN alert_channels ch ON ch.id = r.channel_id
         LEFT JOIN escalation_policies ep ON ep.id = r.policy_id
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
      r#"SELECT r.id, r.project_id, p.slug AS "project_slug?", r.channel_id, r.policy_id,
                coalesce(ch.name, ep.name) AS "target_name!", r.check_id, r.tags, r.events, r.key, r.created_at
         FROM alert_routes r LEFT JOIN projects p ON p.id = r.project_id
         LEFT JOIN alert_channels ch ON ch.id = r.channel_id
         LEFT JOIN escalation_policies ep ON ep.id = r.policy_id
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
}

/// A route as stored, once it names only what its owner holds.
pub(crate) struct ValidRoute {
  pub tags: Vec<String>,
  pub events: Vec<String>,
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
  let found = sqlx::query!(
    r#"SELECT ($1::uuid IS NULL OR EXISTS (SELECT 1 FROM alert_channels WHERE id = $1 AND org_id = $4 AND deleted_at IS NULL)) AS "channel!",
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
  Ok(ValidRoute { tags, events })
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
    "INSERT INTO alert_routes (org_id, project_id, channel_id, policy_id, check_id, tags, events, key)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
     RETURNING id, project_id, (SELECT slug FROM projects WHERE id = project_id) AS project_slug, channel_id,
               policy_id, coalesce((SELECT name FROM alert_channels WHERE id = channel_id),
                                   (SELECT name FROM escalation_policies WHERE id = policy_id)) AS \"target_name!\",
               check_id, tags, events, key, created_at",
    owner.org().org_id,
    owner.project(),
    input.channel_id,
    input.policy_id,
    input.check_id,
    &valid.tags,
    &valid.events,
    key,
  )
  .fetch_one(&mut **tx)
  .await
}

/// Replaces where a route sends and what it covers, keeping its key. Open
/// incidents keep paging by the plan the route had when they opened.
pub(crate) async fn replace(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  owner: Owner<'_>,
  id: Uuid,
  input: &RouteInput,
  valid: &ValidRoute,
) -> sqlx::Result<Option<Route>> {
  sqlx::query_as!(
    Route,
    "UPDATE alert_routes SET channel_id = $4, policy_id = $5, check_id = $6, tags = $7, events = $8
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3
     RETURNING id, project_id, (SELECT slug FROM projects WHERE id = project_id) AS project_slug, channel_id,
               policy_id, coalesce((SELECT name FROM alert_channels WHERE id = channel_id),
                                   (SELECT name FROM escalation_policies WHERE id = policy_id)) AS \"target_name!\",
               check_id, tags, events, key, created_at",
    id,
    owner.org().org_id,
    owner.project(),
    input.channel_id,
    input.policy_id,
    input.check_id,
    &valid.tags,
    &valid.events,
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

/// What a dependency check asks routes about.
#[derive(Clone, Copy)]
pub(crate) enum Uses {
  Channel(Uuid),
  Policy(Uuid),
}

/// The routes that send to a channel or a policy, each as a phrase saying
/// what it covers: "every incident in Web", "incidents tagged checkout in
/// every project", "Checkout API's incidents".
pub(crate) async fn using(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  uses: Uses,
) -> sqlx::Result<Vec<String>> {
  Ok(
    using_routes(tx, org, uses)
      .await?
      .into_iter()
      .map(|(_, _, covers)| covers)
      .collect(),
  )
}

/// The same routes with their ids and projects' slugs.
pub(crate) async fn using_routes(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  uses: Uses,
) -> sqlx::Result<Vec<(Uuid, Option<String>, String)>> {
  let (channel, policy) = match uses {
    Uses::Channel(id) => (Some(id), None),
    Uses::Policy(id) => (None, Some(id)),
  };
  let rows = sqlx::query!(
    r#"SELECT r.id, p.slug AS "slug?", p.name AS "project?", c.name AS "check_name?", r.tags
       FROM alert_routes r
       LEFT JOIN projects p ON p.id = r.project_id
       LEFT JOIN checks c ON c.id = r.check_id
       WHERE r.org_id = $1 AND (r.channel_id = $2 OR r.policy_id = $3)
       ORDER BY r.project_id IS NOT NULL, p.name, r.created_at"#,
    org,
    channel,
    policy,
  )
  .fetch_all(&mut **tx)
  .await?;
  Ok(
    rows
      .into_iter()
      .map(|row| {
        let what = match (row.check_name, row.tags.is_empty()) {
          (Some(check), _) => format!("{check}'s incidents"),
          (None, false) => format!("incidents tagged {}", or_list(&row.tags)),
          (None, true) => "every incident".to_owned(),
        };
        let covers = match row.project {
          Some(project) if !what.ends_with("'s incidents") => format!("{what} in {project}"),
          Some(_) => what,
          None => format!("{what} in every project"),
        };
        (row.id, row.slug, covers)
      })
      .collect(),
  )
}

fn or_list(items: &[String]) -> String {
  match items.split_last() {
    Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
    _ => items.concat(),
  }
}

/// "the route for every incident in Web", or "3 routes (…, … and …)".
pub(crate) fn listed(routes: &[String]) -> String {
  match routes {
    [] => String::new(),
    [one] => format!("the route for {one}"),
    many => {
      let (last, rest) = many.split_last().unwrap_or((&many[0], &[]));
      format!("{} routes ({} and {last})", many.len(), rest.join(", "))
    },
  }
}

/// Reading the organization's channels and policies: everyone but a guest,
/// and a guest who manages a project's routes, which name them.
pub(crate) fn may_list(access: &OrgAccess) -> ApiResult<()> {
  access
    .require(crate::access::OrgAction::AlertsRead)
    .or_else(|_| access.allow_somewhere(crate::access::ProjectAction::AlertsEdit))
}
