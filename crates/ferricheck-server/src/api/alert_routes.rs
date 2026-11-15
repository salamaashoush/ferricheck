//! Alert routes: which incidents, and which alerts about the organization's
//! own infrastructure, go where. A project's routes cover its checks (and
//! its tunnels); the organization's cover every project's, and each project
//! lists them after its own. Every route that covers an incident sends; the
//! organization's fallback route takes what none covers. Channels and
//! escalation policies stay the organization's either way. The
//! organization's list holds its own and every reached project's, as the
//! other organization sections do.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::checks::normalize_tags;
use crate::api::owner::Owner;
use crate::api::types::Page;
use crate::api::types::ProjectFacet;
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_routes, create_route))
    .routes(routes!(get_route, update_route, delete_route))
    .routes(routes!(list_project_routes, create_project_route))
    .routes(routes!(get_project_route, update_project_route, delete_project_route))
    .routes(routes!(check_alerting))
}

pub const SEVERITIES: [&str; 3] = ["critical", "major", "minor"];

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Route {
  pub id: Uuid,
  /// The project whose checks it covers; `null` for the organization's,
  /// which cover every project's.
  pub project_id: Option<Uuid>,
  pub project_slug: Option<String>,
  /// `incidents`, or `infrastructure`: alerts about locations, runners and
  /// tunnels.
  pub subject: String,
  /// The organization's route for what no other route covers; it is never
  /// deleted.
  pub fallback: bool,
  /// At most one of channel and policy; neither on a fallback route that
  /// emails the owners and admins.
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  /// The channel's or the policy's name, or "Owners and admins", readable by
  /// anyone who reads the route.
  pub target_name: String,
  /// One check of the project. With neither it nor `tags`, the route
  /// covers every check it reaches.
  pub check_id: Option<Uuid>,
  pub check_name: Option<String>,
  /// Checks carrying any of these.
  pub tags: Vec<String>,
  /// The severities it covers.
  pub severities: Vec<String>,
  /// Any of `opened`, `acknowledged`, `resolved`.
  pub events: Vec<String>,
  /// What it covers, as a phrase: "critical incidents tagged checkout in Web".
  pub covers: String,
  /// The key of a route a deploy file declares: the next deploy replaces
  /// it, or removes it once the file no longer does.
  pub key: Option<String>,
  pub created_at: DateTime<Utc>,
}

struct RouteRow {
  id: Uuid,
  project_id: Option<Uuid>,
  project_slug: Option<String>,
  project_name: Option<String>,
  subject: String,
  fallback: bool,
  channel_id: Option<Uuid>,
  policy_id: Option<Uuid>,
  target_name: String,
  check_id: Option<Uuid>,
  check_name: Option<String>,
  tags: Vec<String>,
  severities: Vec<String>,
  events: Vec<String>,
  key: Option<String>,
  created_at: DateTime<Utc>,
}

fn or_list(items: &[String]) -> String {
  match items.split_last() {
    Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
    _ => items.concat(),
  }
}

/// What a route covers, as a phrase: "every incident in Web", "critical
/// incidents tagged checkout in every project", "Checkout API's
/// incidents", "locations, runners and tunnels".
fn covers(row: &RouteRow) -> String {
  if row.fallback {
    return "incidents no other route covers".to_owned();
  }
  let all_severities = row.severities.len() == SEVERITIES.len();
  let what = if row.subject == "infrastructure" {
    match row.project_name {
      Some(_) => "the project's tunnels".to_owned(),
      None => "locations, runners and tunnels".to_owned(),
    }
  } else {
    let incidents = if all_severities {
      "incidents".to_owned()
    } else {
      format!("{} incidents", or_list(&row.severities))
    };
    match (&row.check_name, row.tags.is_empty()) {
      (Some(check), _) => format!("{check}'s {incidents}"),
      (None, false) => format!("{incidents} tagged {}", or_list(&row.tags)),
      (None, true) if all_severities => "every incident".to_owned(),
      (None, true) => incidents,
    }
  };
  if row.check_name.is_some() || row.subject == "infrastructure" {
    return what;
  }
  match &row.project_name {
    Some(project) => format!("{what} in {project}"),
    None => format!("{what} in every project"),
  }
}

impl From<RouteRow> for Route {
  fn from(row: RouteRow) -> Self {
    let covers = covers(&row);
    Self {
      id: row.id,
      project_id: row.project_id,
      project_slug: row.project_slug,
      subject: row.subject,
      fallback: row.fallback,
      channel_id: row.channel_id,
      policy_id: row.policy_id,
      target_name: row.target_name,
      check_id: row.check_id,
      check_name: row.check_name,
      tags: row.tags,
      severities: row.severities,
      events: row.events,
      covers,
      key: row.key,
      created_at: row.created_at,
    }
  }
}

pub(crate) fn route_data(route: &Route) -> serde_json::Value {
  json!({ "subject": route.subject, "channelId": route.channel_id, "policyId": route.policy_id,
          "checkId": route.check_id, "tags": route.tags, "severities": route.severities, "events": route.events,
          "key": route.key })
}

/// Routes of the organization `org`: one by `id`, those of `project` with
/// the organization's after them, or (without `project`) the
/// organization's then those of `projects`, every live one when none.
async fn fetch<'e, E>(
  executor: E,
  org: Uuid,
  project: Option<Uuid>,
  projects: Option<&[Uuid]>,
  id: Option<Uuid>,
) -> sqlx::Result<Vec<Route>>
where
  E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
  let rows = sqlx::query_as!(
    RouteRow,
    r#"SELECT r.id, r.project_id, p.slug AS "project_slug?", p.name AS "project_name?", r.subject, r.fallback,
              r.channel_id, r.policy_id, coalesce(ch.name, ep.name, 'Owners and admins') AS "target_name!",
              r.check_id, c.name AS "check_name?", r.tags, r.severities, r.events, r.key, r.created_at
       FROM alert_routes r
       LEFT JOIN projects p ON p.id = r.project_id
       LEFT JOIN checks c ON c.id = r.check_id
       LEFT JOIN alert_channels ch ON ch.id = r.channel_id
       LEFT JOIN escalation_policies ep ON ep.id = r.policy_id
       WHERE r.org_id = $1
         AND ($4::uuid IS NULL OR r.id = $4)
         AND (r.project_id IS NULL
              OR ($2::uuid IS NOT NULL AND r.project_id = $2)
              OR ($2::uuid IS NULL AND p.deleted_at IS NULL AND ($3::uuid[] IS NULL OR r.project_id = ANY($3))))
       ORDER BY (r.project_id IS NULL) = ($2::uuid IS NULL) DESC, r.fallback, p.slug, r.created_at, r.id"#,
    org,
    project,
    projects,
    id,
  )
  .fetch_all(executor)
  .await?;
  Ok(rows.into_iter().map(Route::from).collect())
}

async fn own(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<Route> {
  fetch(&state.db, owner.org().org_id, owner.project(), None, Some(id))
    .await?
    .pop()
    .filter(|route| route.project_id == owner.project())
    .ok_or(ApiError::NotFound("route"))
}

/// List alert routes.
///
/// The organization's own routes, covering every project, then the routes
/// of every project the caller reaches, or of those `project` names.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path), ProjectFacet),
  responses((status = 200, body = Page<Route>)))]
async fn list_routes(
  State(state): State<AppState>,
  access: OrgAccess,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<Route>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(Page::all(
    fetch(&state.db, access.org_id, None, within.projects(), None).await?,
  )))
}

/// List a project's alert routes.
///
/// The project's routes, then the organization's, which cover it too.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = Page<Route>)))]
async fn list_project_routes(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<Page<Route>>> {
  Ok(Json(Page::all(
    fetch(&state.db, access.org_id, Some(access.project_id), None, None).await?,
  )))
}

/// Get an alert route.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Route)))]
async fn get_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Route>> {
  Ok(Json(own(&state, Owner::Org(&access), path.1).await?))
}

/// Get a project's alert route.
///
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
  /// `incidents` unless given, or `infrastructure`.
  pub subject: Option<String>,
  pub channel_id: Option<Uuid>,
  pub policy_id: Option<Uuid>,
  /// One of the project's checks; only a project's route names one.
  pub check_id: Option<Uuid>,
  /// Narrows the route to checks carrying any of these; not beside `checkId`.
  #[serde(default)]
  pub tags: Vec<String>,
  /// Narrows the route to incidents of these severities; every one unless
  /// given.
  pub severities: Option<Vec<String>>,
  /// Defaults to `opened` and `resolved`.
  pub events: Option<Vec<String>>,
}

/// A route as stored, once it names only what its owner holds.
pub(crate) struct ValidRoute {
  pub subject: String,
  pub tags: Vec<String>,
  pub severities: Vec<String>,
  pub events: Vec<String>,
}

/// The severities given, in their order of how bad, or all of them.
fn severities_of(input: Option<&[String]>) -> ApiResult<Vec<String>> {
  let mut severities: Vec<String> = match input {
    Some(given) => given.to_vec(),
    None => SEVERITIES.iter().map(|s| (*s).to_owned()).collect(),
  };
  if severities.is_empty() || severities.iter().any(|s| !SEVERITIES.contains(&s.as_str())) {
    return Err(ApiError::invalid(
      "severities",
      "severities are critical, major and minor",
    ));
  }
  severities.sort_by_key(|s| SEVERITIES.iter().position(|known| known == s));
  severities.dedup();
  Ok(severities)
}

fn events_of(input: Option<&[String]>, subject: &str) -> ApiResult<Vec<String>> {
  let events = input.map_or_else(|| vec!["opened".to_owned(), "resolved".to_owned()], <[String]>::to_vec);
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
  if subject == "infrastructure" && events.iter().any(|e| e == "acknowledged") {
    return Err(ApiError::invalid(
      "events",
      "alerts about infrastructure open and resolve; nobody acknowledges them",
    ));
  }
  Ok(events)
}

/// Checks a route against its owner, and against what it is: `fallback`
/// for the organization's fallback route, whose reach is fixed and which
/// may send nowhere but to the owners and admins.
pub(crate) async fn check_route(
  state: &AppState,
  owner: Owner<'_>,
  input: &RouteInput,
  fallback: bool,
) -> ApiResult<ValidRoute> {
  let subject = input.subject.clone().unwrap_or_else(|| "incidents".to_owned());
  if !matches!(subject.as_str(), "incidents" | "infrastructure") {
    return Err(ApiError::invalid(
      "subject",
      "a route covers incidents or infrastructure",
    ));
  }
  let targets = usize::from(input.channel_id.is_some()) + usize::from(input.policy_id.is_some());
  if targets > 1 || (targets == 0 && !fallback) {
    return Err(ApiError::invalid(
      "channelId",
      "send to a channel or to an escalation policy",
    ));
  }
  let tags = normalize_tags(&input.tags)?;
  let severities = severities_of(input.severities.as_deref())?;
  let events = events_of(input.events.as_deref(), &subject)?;
  let narrowed = input.check_id.is_some() || !tags.is_empty();
  if fallback && (subject != "incidents" || narrowed || severities.len() != SEVERITIES.len()) {
    return Err(ApiError::Unprocessable(
      "the fallback route covers every incident no other route covers; only where it sends and when change".to_owned(),
    ));
  }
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
  if subject == "infrastructure" && input.policy_id.is_some() {
    return Err(ApiError::invalid(
      "policyId",
      "alerts about infrastructure are announced, not escalated: send them to a channel",
    ));
  }
  if subject == "infrastructure" && narrowed {
    return Err(ApiError::Unprocessable(
      "a route for infrastructure covers every location, runner and tunnel in its reach".to_owned(),
    ));
  }
  if input.policy_id.is_some() && !events.iter().any(|e| e == "opened") {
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
  Ok(ValidRoute {
    subject,
    tags,
    severities,
    events,
  })
}

/// Create an alert route.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/alert-routes", tag = "alerting", params(("org" = String, Path)),
  request_body = RouteInput, responses((status = 201, body = Route)))]
async fn create_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<RouteInput>,
) -> ApiResult<(StatusCode, Json<Route>)> {
  create_at(&state, Owner::Org(&access), input).await
}

/// Create a project's alert route.
///
/// A route of the project, covering its checks or its tunnels.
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
  let valid = check_route(state, owner, &input, false).await?;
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
  let id = sqlx::query_scalar!(
    "INSERT INTO alert_routes (org_id, project_id, subject, channel_id, policy_id, check_id, tags, severities, events, key)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
     RETURNING id",
    owner.org().org_id,
    owner.project(),
    valid.subject,
    input.channel_id,
    input.policy_id,
    input.check_id,
    &valid.tags,
    &valid.severities,
    &valid.events,
    key,
  )
  .fetch_one(&mut **tx)
  .await?;
  fetched(tx, owner, id).await
}

async fn fetched(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, owner: Owner<'_>, id: Uuid) -> sqlx::Result<Route> {
  fetch(&mut **tx, owner.org().org_id, owner.project(), None, Some(id))
    .await?
    .pop()
    .ok_or(sqlx::Error::RowNotFound)
}

/// Replaces where a route sends and what it covers, keeping its key and
/// whether it is the fallback. Open incidents keep paging by the plan the
/// route had when they opened.
pub(crate) async fn replace(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  owner: Owner<'_>,
  id: Uuid,
  input: &RouteInput,
  valid: &ValidRoute,
) -> sqlx::Result<Option<Route>> {
  let updated = sqlx::query!(
    "UPDATE alert_routes SET subject = $4, channel_id = $5, policy_id = $6, check_id = $7, tags = $8, severities = $9,
            events = $10
     WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3",
    id,
    owner.org().org_id,
    owner.project(),
    valid.subject,
    input.channel_id,
    input.policy_id,
    input.check_id,
    &valid.tags,
    &valid.severities,
    &valid.events,
  )
  .execute(&mut **tx)
  .await?;
  if updated.rows_affected() == 0 {
    return Ok(None);
  }
  fetched(tx, owner, id).await.map(Some)
}

/// Replace an alert route.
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

/// Replace a project's alert route.
///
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
  let current = own(state, owner, id).await?;
  let valid = check_route(state, owner, &input, current.fallback).await?;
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

/// Delete an alert route.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204), (status = 409)))]
async fn delete_route(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  delete_at(&state, Owner::Org(&access), path.1).await
}

/// Delete a project's alert route.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_project_route(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<StatusCode> {
  delete_at(&state, Owner::Project(&access), path.2).await
}

/// Open incidents the route started paging carry on by their copy of it,
/// and everyone it paged still hears them end.
async fn delete_at(state: &AppState, owner: Owner<'_>, id: Uuid) -> ApiResult<StatusCode> {
  owner.manage()?;
  if own(state, owner, id).await?.fallback {
    return Err(ApiError::Conflict(
      "the fallback route is never deleted; change where it sends instead".to_owned(),
    ));
  }
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM alert_routes WHERE id = $1 AND org_id = $2 AND project_id IS NOT DISTINCT FROM $3 AND NOT fallback",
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

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckAlerting {
  /// The check's severity, which routes narrow by.
  pub severity: String,
  /// The routes an incident of the check would page: every one that covers
  /// it, or the fallback when none does.
  pub routes: Vec<CoveringRoute>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CoveringRoute {
  #[serde(flatten)]
  pub route: Route,
  /// Whom the first page reaches now.
  pub reaches: Vec<String>,
}

/// Get who hears about a check.
///
/// Who hears when a check fails: the routes covering it now, and whom each
/// reaches first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/checks/{id}/alerting", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = CheckAlerting)))]
async fn check_alerting(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<CheckAlerting>> {
  let (_, _, check) = path;
  let severity = sqlx::query_scalar!(
    "SELECT severity FROM checks WHERE id = $1 AND project_id = $2",
    check,
    access.project_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("check"))?;
  let matched = sqlx::query_scalar!(
    r#"SELECT r.id FROM checks c
       JOIN alert_routes r ON r.org_id = $1 AND r.subject = 'incidents' AND NOT r.fallback
       WHERE c.id = $2
         AND (r.project_id IS NULL OR r.project_id = c.project_id)
         AND (r.check_id IS NULL OR r.check_id = c.id)
         AND (cardinality(r.tags) = 0 OR r.tags && c.tags)
         AND c.severity = ANY(r.severities)"#,
    access.org_id,
    check,
  )
  .fetch_all(&state.db)
  .await?;
  let all = fetch(&state.db, access.org_id, Some(access.project_id), None, None).await?;
  let routes: Vec<Route> = if matched.is_empty() {
    all.into_iter().filter(|route| route.fallback).collect()
  } else {
    all.into_iter().filter(|route| matched.contains(&route.id)).collect()
  };
  let mut covering = Vec::with_capacity(routes.len());
  for route in routes {
    let reaches = match (route.channel_id, route.policy_id) {
      (Some(_), _) => vec![route.target_name.clone()],
      (None, Some(policy)) => {
        sqlx::query_scalar!(
          "SELECT ch.name FROM escalation_targets t JOIN alert_channels ch ON ch.id = t.channel_id
           WHERE t.policy_id = $1 AND t.position = 0 ORDER BY t.ordinal",
          policy
        )
        .fetch_all(&state.db)
        .await?
      },
      (None, None) => vec!["Owners and admins".to_owned()],
    };
    covering.push(CoveringRoute { route, reaches });
  }
  Ok(Json(CheckAlerting {
    severity,
    routes: covering,
  }))
}

/// What a dependency check asks routes about.
#[derive(Clone, Copy)]
pub(crate) enum Uses {
  Channel(Uuid),
  Policy(Uuid),
}

/// The routes that send to a channel or a policy, each as the phrase saying
/// what it covers.
pub(crate) async fn using(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  uses: Uses,
) -> sqlx::Result<Vec<String>> {
  Ok(
    using_routes(tx, org, uses)
      .await?
      .into_iter()
      .map(|route| route.covers)
      .collect(),
  )
}

/// The same routes, whole.
pub(crate) async fn using_routes(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  org: Uuid,
  uses: Uses,
) -> sqlx::Result<Vec<Route>> {
  let (channel, policy) = match uses {
    Uses::Channel(id) => (Some(id), None),
    Uses::Policy(id) => (None, Some(id)),
  };
  let ids = sqlx::query_scalar!(
    "SELECT id FROM alert_routes WHERE org_id = $1 AND (channel_id = $2 OR policy_id = $3) ORDER BY created_at, id",
    org,
    channel,
    policy,
  )
  .fetch_all(&mut **tx)
  .await?;
  let mut routes = Vec::with_capacity(ids.len());
  for id in ids {
    routes.extend(fetch(&mut **tx, org, None, None, Some(id)).await?);
  }
  Ok(routes)
}

/// "the route for every incident in Web", or "3 routes (…, … and …)".
pub(crate) fn listed(routes: &[String]) -> String {
  match routes.split_last() {
    None => String::new(),
    Some((one, [])) => format!("the route for {one}"),
    Some((last, rest)) => format!("{} routes ({} and {last})", routes.len(), rest.join(", ")),
  }
}

/// Reading the organization's channels and policies: everyone but a guest,
/// and a guest who manages a project's routes, which name them.
pub(crate) fn may_list(access: &OrgAccess) -> ApiResult<()> {
  access
    .require(crate::access::OrgAction::AlertsRead)
    .or_else(|_| access.allow_somewhere(crate::access::ProjectAction::AlertsEdit))
}
