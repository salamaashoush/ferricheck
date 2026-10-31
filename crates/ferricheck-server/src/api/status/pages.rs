//! Status pages: the organization's public pages, where they live and who
//! may see them.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::api::audit;
use crate::api::types::{ProjectFacet, required, slugify};
use crate::auth::{OrgAccess, reached_projects};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::changed;
use super::public::{ComponentStatus, PublicSubscriptions};

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_page, update, delete))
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
  /// Its components the caller sees.
  pub components: i64,
  /// The slugs of the projects whose checks its components follow, among
  /// those the caller reaches.
  pub projects: Vec<String>,
  /// What its readers see overall now: the worst impact its open reports
  /// give a component.
  pub status: ComponentStatus,
  /// Published reports not yet resolved.
  pub open_reports: i64,
  /// Reports automation drafted, waiting for a person.
  pub drafts: i64,
  /// Confirmed subscribers.
  pub subscribers: i64,
  /// What readers may subscribe with.
  pub subscriptions: PublicSubscriptions,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageDetail {
  #[serde(flatten)]
  pub page: StatusPage,
  pub url: String,
  /// The host a custom domain's CNAME record points at.
  pub dns_target: String,
}

/// A page is the organization's, so every member sees it, a guest only one
/// that shows at least one of its projects' checks. Either sees only the
/// components in the projects they reach.
pub(crate) async fn visible(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<()> {
  let visible = sqlx::query_scalar!(
    r#"SELECT EXISTS (
         SELECT 1 FROM status_pages p WHERE p.id = $1 AND p.org_id = $2 AND ($3::uuid[] IS NULL OR $4 OR EXISTS (
           SELECT 1 FROM status_components sc JOIN status_component_checks cc ON cc.component_id = sc.id
           JOIN checks c ON c.id = cc.check_id
           WHERE sc.page_id = p.id AND c.project_id = ANY($3)))) AS "e!""#,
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

/// Locks one of the organization's pages for a change.
pub(crate) async fn lock(tx: &mut Transaction<'_, Postgres>, org: Uuid, id: Uuid) -> ApiResult<()> {
  sqlx::query_scalar!(
    "SELECT id FROM status_pages WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    org
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  Ok(())
}

async fn pages(
  state: &AppState,
  access: &OrgAccess,
  id: Option<Uuid>,
  named: Option<&[Uuid]>,
) -> ApiResult<Vec<StatusPage>> {
  let rows = sqlx::query!(
    r#"SELECT p.id, p.slug, p.title, p.description, p.custom_domain, p.published, p.created_at,
              (SELECT count(*) FROM status_components sc
               WHERE sc.page_id = p.id AND (NOT EXISTS (
                 SELECT 1 FROM status_component_checks cc WHERE cc.component_id = sc.id) OR EXISTS (
                 SELECT 1 FROM status_component_checks cc JOIN checks c ON c.id = cc.check_id
                 JOIN projects pr ON pr.id = c.project_id
                 WHERE cc.component_id = sc.id AND pr.deleted_at IS NULL
                   AND ($3::uuid[] IS NULL OR c.project_id = ANY($3))))) AS "components!",
              coalesce((SELECT array_agg(DISTINCT pr.slug)
                        FROM status_components sc JOIN status_component_checks cc ON cc.component_id = sc.id
                        JOIN checks c ON c.id = cc.check_id JOIN projects pr ON pr.id = c.project_id
                        WHERE sc.page_id = p.id AND pr.deleted_at IS NULL
                          AND ($3::uuid[] IS NULL OR pr.id = ANY($3))), '{}') AS "projects!",
              (SELECT rc.impact FROM status_report_components rc JOIN status_reports r ON r.id = rc.report_id
               WHERE r.page_id = p.id AND NOT r.draft
               ORDER BY array_position(ARRAY['major_outage', 'partial_outage', 'degraded', 'maintenance'], rc.impact)
               LIMIT 1) AS impact,
              (SELECT count(*) FROM status_reports r WHERE r.page_id = p.id AND NOT r.draft AND r.resolved_at IS NULL)
                AS "open_reports!",
              (SELECT count(*) FROM status_reports r WHERE r.page_id = p.id AND r.draft) AS "drafts!",
              (SELECT count(*) FROM status_subscribers s WHERE s.page_id = p.id AND s.confirmed_at IS NOT NULL)
                AS "subscribers!",
              p.email_subscriptions, p.webhook_subscriptions, p.feeds
       FROM status_pages p
       WHERE p.org_id = $1 AND ($2::uuid IS NULL OR p.id = $2)
         AND ($3::uuid[] IS NULL OR $4 OR EXISTS (
           SELECT 1 FROM status_components sc JOIN status_component_checks cc ON cc.component_id = sc.id
           JOIN checks c ON c.id = cc.check_id WHERE sc.page_id = p.id AND c.project_id = ANY($3)))
         AND ($5::uuid[] IS NULL OR EXISTS (
           SELECT 1 FROM status_components sc JOIN status_component_checks cc ON cc.component_id = sc.id
           JOIN checks c ON c.id = cc.check_id WHERE sc.page_id = p.id AND c.project_id = ANY($5)))
       ORDER BY p.title"#,
    access.org_id,
    id,
    access.reachable(),
    access.org_wide(),
    named,
  )
  .fetch_all(&state.db)
  .await?;
  rows
    .into_iter()
    .map(|row| {
      Ok(StatusPage {
        status: ComponentStatus::of(row.impact.as_deref().map(str::parse).transpose()?),
        id: row.id,
        slug: row.slug,
        title: row.title,
        description: row.description,
        custom_domain: row.custom_domain,
        published: row.published,
        created_at: row.created_at,
        components: row.components,
        projects: row.projects,
        open_reports: row.open_reports,
        drafts: row.drafts,
        subscribers: row.subscribers,
        subscriptions: PublicSubscriptions {
          email: row.email_subscriptions,
          webhook: row.webhook_subscriptions,
          feeds: row.feeds,
        },
      })
    })
    .collect()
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
  Ok(Json(pages(&state, &access, None, named.as_deref()).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PageInput {
  pub title: String,
  pub slug: Option<String>,
  #[serde(default)]
  pub description: String,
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
async fn custom_domain(state: &AppState, page: Uuid, given: &str) -> ApiResult<Option<String>> {
  let domain = given.trim().trim_end_matches('.').to_ascii_lowercase();
  if domain.is_empty() {
    return Ok(None);
  }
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
    r#"SELECT EXISTS (SELECT 1 FROM status_pages WHERE custom_domain = $1 AND id <> $2) AS "taken!""#,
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

/// Creates a draft page; it is published from its settings once its
/// components are in place.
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
  let mut tx = state.db.begin().await?;
  let id = sqlx::query_scalar!(
    "INSERT INTO status_pages (org_id, slug, title, description) VALUES ($1, $2, $3, $4) RETURNING id",
    access.org_id,
    slug,
    title,
    input.description.trim(),
  )
  .fetch_one(&mut *tx)
  .await
  .map_err(|error| match input.slug {
    Some(_) => ApiError::from(error),
    None => ApiError::from(error).derived("slug", "title", || {
      format!("another status page already has the address /status/{slug}; choose another title")
    }),
  })?;
  audit::record(&mut *tx, &access, "status_page.created", id, json!({ "slug": slug })).await?;
  changed(&mut tx, access.org_id, id).await?;
  tx.commit().await?;
  let page = pages(&state, &access, Some(id), None)
    .await?
    .pop()
    .ok_or(ApiError::NotFound("status page"))?;
  Ok((StatusCode::CREATED, Json(page)))
}

pub(crate) async fn detail(state: &AppState, access: &OrgAccess, id: Uuid) -> ApiResult<StatusPageDetail> {
  visible(state, access, id).await?;
  let page = pages(state, access, Some(id), None)
    .await?
    .pop()
    .ok_or(ApiError::NotFound("status page"))?;
  let url = state.config.link(&format!("/status/{}", page.slug));
  let dns_target = state.config.public_url.host_str().unwrap_or_default().to_owned();
  Ok(StatusPageDetail { page, url, dns_target })
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = StatusPageDetail)))]
async fn get_page(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<StatusPageDetail>> {
  let (_, id) = path;
  Ok(Json(detail(&state, &access, id).await?))
}

/// The settings to change; each one left out stays as it is.
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PageUpdate {
  pub title: Option<String>,
  pub slug: Option<String>,
  pub description: Option<String>,
  /// An empty string removes the domain.
  pub custom_domain: Option<String>,
  pub published: Option<bool>,
  pub email_subscriptions: Option<bool>,
  pub webhook_subscriptions: Option<bool>,
  pub feeds: Option<bool>,
}

#[utoipa::path(patch, path = "/api/v1/orgs/{org}/status-pages/{id}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = PageUpdate,
  responses((status = 200, body = StatusPageDetail)))]
async fn update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<PageUpdate>,
) -> ApiResult<Json<StatusPageDetail>> {
  let (_, id) = path;
  access.require(OrgAction::StatusPagesEdit)?;
  let title = input
    .title
    .as_deref()
    .map(|title| required("title", title, 100))
    .transpose()?;
  let slug = input.slug.as_deref().map(page_slug).transpose()?;
  let domain = match input.custom_domain.as_deref() {
    Some(given) => Some(custom_domain(&state, id, given).await?),
    None => None,
  };
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, id).await?;
  let page = sqlx::query!(
    r#"UPDATE status_pages SET title = coalesce($2, title), slug = coalesce($3, slug),
              description = coalesce($4, description),
              custom_domain = CASE WHEN $5 THEN $6 ELSE custom_domain END,
              published = coalesce($7, published),
              email_subscriptions = coalesce($8, email_subscriptions),
              webhook_subscriptions = coalesce($9, webhook_subscriptions),
              feeds = coalesce($10, feeds)
       WHERE id = $1
       RETURNING slug, custom_domain, published"#,
    id,
    title,
    slug,
    input.description.as_deref().map(str::trim),
    domain.is_some(),
    domain.flatten(),
    input.published,
    input.email_subscriptions,
    input.webhook_subscriptions,
    input.feeds,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "status_page.updated",
    id,
    json!({ "slug": page.slug, "customDomain": page.custom_domain, "published": page.published }),
  )
  .await?;
  changed(&mut tx, access.org_id, id).await?;
  tx.commit().await?;
  Ok(Json(detail(&state, &access, id).await?))
}

/// Deletes the page with its components; its address stops answering at
/// once.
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
  changed(&mut tx, access.org_id, id).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
