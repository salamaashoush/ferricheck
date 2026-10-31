//! Public status pages: which components are up, 90 days of daily uptime,
//! and notices posted by the team.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::{ProjectFacet, non_empty, required, slugify};
use crate::auth::{OrgAccess, reached_projects};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_page, update, delete))
    .routes(routes!(set_components))
    .routes(routes!(list_notices, create_notice))
    .routes(routes!(update_notice, delete_notice))
    .routes(routes!(public_page))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusPage {
  pub id: Uuid,
  pub slug: String,
  pub title: String,
  pub description: String,
  pub custom_domain: Option<String>,
  pub published: bool,
  pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Component {
  pub check_id: Uuid,
  pub name: String,
  #[serde(default)]
  pub group_name: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageDetail {
  #[serde(flatten)]
  pub page: StatusPage,
  pub components: Vec<Component>,
  pub url: String,
  /// The host a custom domain's CNAME record points at.
  pub dns_target: String,
}

/// The organization's status pages the caller sees: every one for its
/// members, the pages showing a check of their projects for a guest. With
/// `project`, only the pages showing a check of those projects.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages", tag = "status-pages", params(("org" = String, Path), ProjectFacet),
  responses((status = 200, body = Vec<StatusPage>)))]
async fn list(
  State(state): State<AppState>,
  access: OrgAccess,
  axum_extra::extract::Query(facet): axum_extra::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Vec<StatusPage>>> {
  let named = reached_projects(&state, &access, &facet.project).await?;
  let pages = sqlx::query_as!(
    StatusPage,
    "SELECT p.id, p.slug, p.title, p.description, p.custom_domain, p.published, p.created_at FROM status_pages p
     WHERE p.org_id = $1 AND ($2::uuid[] IS NULL OR $3 OR EXISTS (
       SELECT 1 FROM status_page_components pc JOIN checks c ON c.id = pc.check_id
       WHERE pc.page_id = p.id AND c.project_id = ANY($2)))
       AND ($4::uuid[] IS NULL OR EXISTS (
         SELECT 1 FROM status_page_components pc JOIN checks c ON c.id = pc.check_id
         WHERE pc.page_id = p.id AND c.project_id = ANY($4)))
     ORDER BY p.title",
    access.org_id,
    access.reachable(),
    access.org_wide(),
    named.as_deref(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(pages))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PageInput {
  pub title: String,
  pub slug: Option<String>,
  #[serde(default)]
  pub description: String,
  pub custom_domain: Option<String>,
  #[serde(default)]
  pub published: bool,
}

fn page_slug(slug: &str) -> ApiResult<String> {
  let slug = slugify(slug);
  if slug.len() < 2 {
    return Err(ApiError::invalid(
      "slug",
      "the slug needs at least two letters or digits",
    ));
  }
  Ok(slug)
}

/// The page's custom domain as a lowercase hostname, or `None` to clear it.
/// Nothing here serves the domain: it is stored for the proxy that does.
async fn custom_domain(state: &AppState, page: Option<Uuid>, given: Option<&str>) -> ApiResult<Option<String>> {
  let Some(domain) = given
    .map(|domain| domain.trim().trim_end_matches('.').to_ascii_lowercase())
    .filter(|domain| !domain.is_empty())
  else {
    return Ok(None);
  };
  let label_ok = |label: &str| {
    (1..=63).contains(&label.len())
      && !label.starts_with('-')
      && !label.ends_with('-')
      && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
  };
  if domain.len() > 253
    || domain.parse::<std::net::IpAddr>().is_ok()
    || domain.split('.').count() < 2
    || !domain.split('.').all(label_ok)
  {
    return Err(ApiError::invalid(
      "customDomain",
      "enter a hostname such as status.example.com, without https:// or a path",
    ));
  }
  if state.config.public_url.host_str() == Some(domain.as_str()) {
    return Err(ApiError::invalid(
      "customDomain",
      "that is this server's own address; use a domain of yours",
    ));
  }
  let taken = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_pages WHERE custom_domain = $1 AND id IS DISTINCT FROM $2) AS "taken!""#,
    domain,
    page,
  )
  .fetch_one(&state.db)
  .await?;
  if taken {
    return Err(ApiError::invalid(
      "customDomain",
      "another status page already uses that domain",
    ));
  }
  Ok(Some(domain))
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages", tag = "status-pages", params(("org" = String, Path)),
  request_body = PageInput, responses((status = 201, body = StatusPage)))]
async fn create(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<PageInput>,
) -> ApiResult<(StatusCode, Json<StatusPage>)> {
  access.require(OrgAction::StatusPagesEdit)?;
  let title = required("title", &input.title, 100)?;
  let slug = match input.slug.as_deref() {
    Some(slug) => page_slug(slug)?,
    None => {
      page_slug(&title).map_err(|_| ApiError::invalid("title", "the title needs at least two letters or digits"))?
    },
  };
  let domain = custom_domain(&state, None, input.custom_domain.as_deref()).await?;
  let mut tx = state.db.begin().await?;
  let page = sqlx::query_as!(
    StatusPage,
    "INSERT INTO status_pages (org_id, slug, title, description, custom_domain, published) VALUES ($1, $2, $3, $4, $5, $6)
     RETURNING id, slug, title, description, custom_domain, published, created_at",
    access.org_id,
    slug,
    title,
    input.description.trim(),
    domain,
    input.published,
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match input.slug {
    Some(_) => ApiError::from(error),
    None => ApiError::from(error).derived("slug", "title", || {
      format!("another status page already has the address /status/{slug}; choose another title")
    }),
  })?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.created",
    page.id,
    json!({ "slug": page.slug }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(page)))
}

/// A page is the organization's, so every member sees it, a guest only one
/// that shows at least one of its projects' checks. Either sees only the
/// components in the projects they reach.
async fn visible_page(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<()> {
  let visible = sqlx::query_scalar!(
    r#"SELECT EXISTS (
         SELECT 1 FROM status_pages p WHERE p.id = $1 AND p.org_id = $2 AND ($3::uuid[] IS NULL OR $4 OR EXISTS (
           SELECT 1 FROM status_page_components pc JOIN checks c ON c.id = pc.check_id
           WHERE pc.page_id = p.id AND c.project_id = ANY($3)))) AS "e!""#,
    id,
    access.org_id,
    access.reachable(),
    access.org_wide(),
  )
  .fetch_one(&state.db)
  .await?;
  if visible {
    Ok(())
  } else {
    Err(ApiError::NotFound("status page"))
  }
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = StatusPageDetail)))]
async fn get_page(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<StatusPageDetail>> {
  let (_, id) = path;
  visible_page(&state, &access, id).await?;
  let page = sqlx::query_as!(
    StatusPage,
    "SELECT id, slug, title, description, custom_domain, published, created_at FROM status_pages WHERE id = $1 AND org_id = $2",
    id,
    access.org_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  let components = sqlx::query_as!(
    Component,
    "SELECT pc.check_id, pc.name, pc.group_name FROM status_page_components pc JOIN checks c ON c.id = pc.check_id
     WHERE pc.page_id = $1 AND ($2::uuid[] IS NULL OR c.project_id = ANY($2)) ORDER BY pc.position",
    id,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  let url = state.config.link(&format!("/status/{}", page.slug));
  let dns_target = state.config.public_url.host_str().unwrap_or_default().to_owned();
  Ok(Json(StatusPageDetail {
    page,
    components,
    url,
    dns_target,
  }))
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/status-pages/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = PageInput, responses((status = 200, body = StatusPage)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<PageInput>,
) -> ApiResult<Json<StatusPage>> {
  let (_, id) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let title = required("title", &input.title, 100)?;
  let slug = input.slug.as_deref().map(page_slug).transpose()?;
  let domain = custom_domain(&state, Some(id), input.custom_domain.as_deref()).await?;
  let mut tx = state.db.begin().await?;
  let page = sqlx::query_as!(
    StatusPage,
    "UPDATE status_pages SET title = $3, slug = coalesce($4, slug), description = $5, custom_domain = $6, published = $7
     WHERE id = $1 AND org_id = $2
     RETURNING id, slug, title, description, custom_domain, published, created_at",
    id,
    access.org_id,
    title,
    slug,
    input.description.trim(),
    domain,
    input.published,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.updated",
    page.id,
    json!({ "slug": page.slug, "customDomain": page.custom_domain }),
  )
  .await?;
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok(Json(page))
}

/// Deletes the page with its components and notices; its address stops
/// answering at once.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/status-pages/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let mut tx = state.db.begin().await?;
  let slug = sqlx::query_scalar!(
    "DELETE FROM status_pages WHERE id = $1 AND org_id = $2 RETURNING slug",
    id,
    access.org_id
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  audit::record(&mut *tx, &access, "status_page.deleted", id, json!({ "slug": slug })).await?;
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok(StatusCode::NO_CONTENT)
}

/// Replaces the page's components, in the order given. Components of
/// checks the caller does not reach (a project they were not given, or one
/// deleted and waiting for its restore) are not theirs to drop: each stays,
/// after the component it followed.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/status-pages/{id}/components", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = Vec<Component>, responses((status = 204)))]
async fn set_components(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(components): Json<Vec<Component>>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  if components.len() > 100 {
    return Err(ApiError::Unprocessable("at most 100 components".to_owned()));
  }
  let mut tx = state.db.begin().await?;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_pages WHERE id = $1 AND org_id = $2) AS "e!""#,
    id,
    access.org_id
  )
  .fetch_one(&mut *tx)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("status page"));
  }
  let checks: Vec<Uuid> = components.iter().map(|c| c.check_id).collect();
  let found = sqlx::query_scalar!(
    r#"SELECT count(DISTINCT id) AS "n!" FROM checks
       WHERE org_id = $1 AND id = ANY($2) AND ($3::uuid[] IS NULL OR project_id = ANY($3))"#,
    access.org_id,
    &checks,
    access.reachable(),
  )
  .fetch_one(&mut *tx)
  .await?;
  let mut distinct = checks.clone();
  distinct.sort_unstable();
  distinct.dedup();
  if usize::try_from(found).unwrap_or(0) != distinct.len() {
    return Err(ApiError::Unprocessable("unknown check".to_owned()));
  }
  let before = sqlx::query!(
    r#"SELECT pc.check_id, pc.name, pc.group_name, ($2::uuid[] IS NULL OR c.project_id = ANY($2)) AS "shown!"
       FROM status_page_components pc JOIN checks c ON c.id = pc.check_id
       WHERE pc.page_id = $1 ORDER BY pc.position"#,
    id,
    access.reachable(),
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut layout = Vec::with_capacity(components.len());
  for component in &components {
    layout.push(Component {
      check_id: component.check_id,
      name: non_empty("component name", &component.name, 100)?,
      group_name: component.group_name.trim().to_owned(),
    });
  }
  let kept = before.into_iter().map(|row| {
    (
      Component {
        check_id: row.check_id,
        name: row.name,
        group_name: row.group_name,
      },
      row.shown,
    )
  });
  sqlx::query!("DELETE FROM status_page_components WHERE page_id = $1", id)
    .execute(&mut *tx)
    .await?;
  for (position, component) in keep_hidden(kept, layout).iter().enumerate() {
    sqlx::query!(
      "INSERT INTO status_page_components (page_id, check_id, name, group_name, position) VALUES ($1, $2, $3, $4, $5)",
      id,
      component.check_id,
      component.name,
      component.group_name,
      i32::try_from(position).unwrap_or(i32::MAX),
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "status_page.components_set",
    id,
    json!({ "checks": checks }),
  )
  .await?;
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok(StatusCode::NO_CONTENT)
}

/// `layout` with the components of `before` the caller could not see
/// (`false` beside them) put back, each after the nearest component before
/// it that stays, or first when none does.
fn keep_hidden(before: impl IntoIterator<Item = (Component, bool)>, layout: Vec<Component>) -> Vec<Component> {
  let mut after: Vec<(Option<Uuid>, Component)> = Vec::new();
  let mut anchor = None;
  for (component, shown) in before {
    if shown {
      if layout.iter().any(|kept| kept.check_id == component.check_id) {
        anchor = Some(component.check_id);
      }
    } else {
      after.push((anchor, component));
    }
  }
  let mut out: Vec<Component> = Vec::with_capacity(layout.len() + after.len());
  let hidden_after = |anchor: Option<Uuid>, out: &mut Vec<Component>, after: &mut Vec<(Option<Uuid>, Component)>| {
    let (here, rest): (Vec<_>, Vec<_>) = std::mem::take(after).into_iter().partition(|(a, _)| *a == anchor);
    *after = rest;
    out.extend(here.into_iter().map(|(_, component)| component));
  };
  hidden_after(None, &mut out, &mut after);
  for component in layout {
    let check = component.check_id;
    out.push(component);
    hidden_after(Some(check), &mut out, &mut after);
  }
  out.extend(after.into_iter().map(|(_, component)| component));
  out
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
  pub id: Uuid,
  pub title: String,
  /// `investigating`, `identified`, `monitoring`, `resolved`, `scheduled`.
  pub status: String,
  /// `none`, `minor`, `major`, `critical`.
  pub impact: String,
  pub body: String,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct NoticeInput {
  pub title: String,
  pub status: String,
  pub impact: String,
  #[serde(default)]
  pub body: String,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/notices", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Vec<Notice>)))]
async fn list_notices(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Vec<Notice>>> {
  let (_, id) = path;
  visible_page(&state, &access, id).await?;
  let notices = sqlx::query_as!(
    Notice,
    "SELECT n.id, n.title, n.status, n.impact, n.body, n.created_at, n.updated_at, n.resolved_at
     FROM status_page_notices n JOIN status_pages p ON p.id = n.page_id
     WHERE n.page_id = $1 AND p.org_id = $2 ORDER BY n.id DESC LIMIT 100",
    id,
    access.org_id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(notices))
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/notices", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = NoticeInput, responses((status = 201, body = Notice)))]
async fn create_notice(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<NoticeInput>,
) -> ApiResult<(StatusCode, Json<Notice>)> {
  let (_, id) = path;
  access.require(OrgAction::NoticesPost)?;
  let title = non_empty("title", &input.title, 200)?;
  let owned = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_pages WHERE id = $1 AND org_id = $2) AS "e!""#,
    id,
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  if !owned {
    return Err(ApiError::NotFound("status page"));
  }
  let mut tx = state.db.begin().await?;
  let notice = sqlx::query_as!(
    Notice,
    "INSERT INTO status_page_notices (page_id, title, status, impact, body, resolved_at)
     VALUES ($1, $2, $3, $4, $5, CASE WHEN $3 = 'resolved' THEN now() END)
     RETURNING id, title, status, impact, body, created_at, updated_at, resolved_at",
    id,
    title,
    input.status,
    input.impact,
    input.body.trim(),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.notice_created",
    notice.id,
    json!({ "pageId": id, "title": notice.title, "status": notice.status, "impact": notice.impact }),
  )
  .await?;
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok((StatusCode::CREATED, Json(notice)))
}

#[utoipa::path(put, path = "/api/v1/orgs/{org}/notices/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = NoticeInput, responses((status = 200, body = Notice)))]
async fn update_notice(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<NoticeInput>,
) -> ApiResult<Json<Notice>> {
  let (_, id) = path;
  access.require(OrgAction::NoticesPost)?;
  let title = non_empty("title", &input.title, 200)?;
  let mut tx = state.db.begin().await?;
  let notice = sqlx::query_as!(
    Notice,
    "UPDATE status_page_notices n SET title = $3, status = $4, impact = $5, body = $6, updated_at = now(),
            resolved_at = CASE WHEN $4 = 'resolved' THEN coalesce(n.resolved_at, now()) END
     FROM status_pages p WHERE n.id = $1 AND p.id = n.page_id AND p.org_id = $2
     RETURNING n.id, n.title, n.status, n.impact, n.body, n.created_at, n.updated_at, n.resolved_at",
    id,
    access.org_id,
    title,
    input.status,
    input.impact,
    input.body.trim(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("notice"))?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.notice_updated",
    id,
    json!({ "title": notice.title, "status": notice.status, "impact": notice.impact }),
  )
  .await?;
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok(Json(notice))
}

#[utoipa::path(delete, path = "/api/v1/orgs/{org}/notices/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 204)))]
async fn delete_notice(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, id) = path;
  access.require(OrgAction::NoticesPost)?;
  let mut tx = state.db.begin().await?;
  let deleted = sqlx::query!(
    "DELETE FROM status_page_notices n USING status_pages p WHERE n.id = $1 AND p.id = n.page_id AND p.org_id = $2",
    id,
    access.org_id
  )
  .execute(&mut *tx)
  .await?;
  if deleted.rows_affected() > 0 {
    audit::record(&mut *tx, &access, "status_page.notice_deleted", id, json!({})).await?;
  }
  tx.commit().await?;
  state.status_cache.lock().clear();
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayUptime {
  pub day: NaiveDate,
  pub uptime: Option<f64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicComponent {
  pub name: String,
  pub group_name: String,
  /// `operational`, `degraded`, `outage`, `unknown`.
  pub status: String,
  pub uptime_90d: Option<f64>,
  pub days: Vec<DayUptime>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicStatus {
  pub title: String,
  pub description: String,
  /// The worst component status.
  pub status: String,
  pub components: Vec<PublicComponent>,
  pub notices: Vec<Notice>,
  pub generated_at: DateTime<Utc>,
}

pub type StatusCache = Mutex<FxHashMap<String, (Instant, Arc<PublicStatus>)>>;
const CACHE_FOR: Duration = Duration::from_secs(30);

/// The data behind a published status page. Cached for 30 seconds, here and
/// by any CDN in front, because a status page sees its traffic during outages.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}", tag = "status-pages", params(("slug" = String, Path)),
  responses((status = 200, body = PublicStatus)))]
async fn public_page(State(state): State<AppState>, Path(slug): Path<String>) -> ApiResult<Response> {
  if let Some((at, cached)) = state.status_cache.lock().get(&slug).cloned()
    && at.elapsed() < CACHE_FOR
  {
    return Ok(cached_response(&cached));
  }
  let status = Arc::new(build_public(&state, &slug).await?);
  state.status_cache.lock().insert(slug, (Instant::now(), status.clone()));
  Ok(cached_response(&status))
}

fn cached_response(status: &PublicStatus) -> Response {
  (
    [(header::CACHE_CONTROL, "public, max-age=30, stale-while-revalidate=60")],
    Json(status),
  )
    .into_response()
}

async fn build_public(state: &AppState, slug: &str) -> ApiResult<PublicStatus> {
  let page = sqlx::query!(
    "SELECT id, title, description FROM status_pages WHERE slug = $1 AND published",
    slug
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  let components = sqlx::query!(
    r#"SELECT pc.name, pc.group_name, pc.check_id,
              (SELECT CASE WHEN bool_or(s.status IN ('failed', 'error')) THEN 'outage'
                           WHEN bool_or(s.status = 'degraded') THEN 'degraded'
                           WHEN count(*) > 0 THEN 'operational' ELSE 'unknown' END
               FROM check_state s WHERE s.check_id = pc.check_id) AS "status!"
       FROM status_page_components pc
       WHERE pc.page_id = $1 AND EXISTS (
         SELECT 1 FROM checks c JOIN projects p ON p.id = c.project_id
         WHERE c.id = pc.check_id AND p.deleted_at IS NULL)
       ORDER BY pc.position"#,
    page.id
  )
  .fetch_all(&state.db)
  .await?;
  let checks: Vec<Uuid> = components.iter().map(|c| c.check_id).collect();
  let days = sqlx::query!(
    r#"SELECT check_id, (hour AT TIME ZONE 'utc')::date AS "day!", sum(runs)::bigint AS "runs!", sum(failures)::bigint AS "failures!"
       FROM check_stats_hourly WHERE check_id = ANY($1) AND hour >= date_trunc('day', now() - interval '89 days')
       GROUP BY check_id, 2 ORDER BY 2"#,
    &checks
  )
  .fetch_all(&state.db)
  .await?;
  let today = Utc::now().date_naive();
  let mut by_check: FxHashMap<Uuid, FxHashMap<NaiveDate, (i64, i64)>> = FxHashMap::default();
  for row in days {
    by_check
      .entry(row.check_id)
      .or_default()
      .insert(row.day, (row.runs, row.failures));
  }
  let ratio = |runs: i64, failures: i64| -> Option<f64> {
    let runs = u32::try_from(runs).ok().filter(|&r| r > 0)?;
    let failures = u32::try_from(failures).unwrap_or(runs).min(runs);
    Some(100.0 * f64::from(runs - failures) / f64::from(runs))
  };
  let components: Vec<PublicComponent> = components
    .into_iter()
    .map(|component| {
      let history = by_check.get(&component.check_id);
      let (mut runs, mut failures) = (0, 0);
      let days = (0..90_u64)
        .rev()
        .map(|back| {
          let day = today - chrono::Days::new(back);
          let (r, f) = history.and_then(|h| h.get(&day)).copied().unwrap_or((0, 0));
          runs += r;
          failures += f;
          DayUptime {
            day,
            uptime: ratio(r, f),
          }
        })
        .collect();
      PublicComponent {
        name: component.name,
        group_name: component.group_name,
        status: component.status,
        uptime_90d: ratio(runs, failures),
        days,
      }
    })
    .collect();
  let status = ["outage", "degraded", "operational"]
    .into_iter()
    .find(|level| components.iter().any(|c| c.status == *level))
    .unwrap_or("unknown")
    .to_owned();
  let notices = sqlx::query_as!(
    Notice,
    "SELECT id, title, status, impact, body, created_at, updated_at, resolved_at FROM status_page_notices
     WHERE page_id = $1 AND (resolved_at IS NULL OR resolved_at > now() - interval '14 days')
     ORDER BY id DESC LIMIT 20",
    page.id
  )
  .fetch_all(&state.db)
  .await?;
  Ok(PublicStatus {
    title: page.title,
    description: page.description,
    status,
    components,
    notices,
    generated_at: Utc::now(),
  })
}
