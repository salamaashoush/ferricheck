//! What anyone may read about a published status page, without signing in:
//! its components with 90 days of history, the reports open now, upcoming
//! maintenance, past reports and each report on its own.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts, State};
use axum::http::header;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::types::{Cursor, Page};
use crate::auth::{Actor, Auth};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::reports::{ComponentImpact, ReportKind, ReportState};
use crate::extract::{Json, Path, Query};

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(public_page))
    .routes(routes!(public_history))
    .routes(routes!(public_report))
    .routes(routes!(public_logo))
    .routes(routes!(domain_check))
}

const DAYS: u64 = 90;

/// One day of a component's history.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayUptime {
  pub day: NaiveDate,
  /// None before the component existed.
  pub uptime: Option<f64>,
  /// The reports that touched it that day.
  pub reports: Vec<DayReport>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayReport {
  pub id: Uuid,
  pub title: String,
  /// The worst it suffered that day.
  pub impact: ComponentImpact,
}

/// `operational`, or the worst impact an open report gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComponentStatus {
  Operational,
  Degraded,
  PartialOutage,
  MajorOutage,
  Maintenance,
}

impl ComponentStatus {
  pub(crate) const fn of(impact: Option<ComponentImpact>) -> Self {
    match impact {
      None => Self::Operational,
      Some(ComponentImpact::Degraded) => Self::Degraded,
      Some(ComponentImpact::PartialOutage) => Self::PartialOutage,
      Some(ComponentImpact::MajorOutage) => Self::MajorOutage,
      Some(ComponentImpact::Maintenance) => Self::Maintenance,
    }
  }

  const fn rank(self) -> u8 {
    match self {
      Self::Operational => 0,
      Self::Maintenance => 1,
      Self::Degraded => 2,
      Self::PartialOutage => 3,
      Self::MajorOutage => 4,
    }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicComponent {
  pub id: Uuid,
  pub name: String,
  pub description: String,
  pub group_name: String,
  pub status: ComponentStatus,
  pub uptime_90d: Option<f64>,
  /// Oldest first.
  pub days: Vec<DayUptime>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicImpact {
  pub name: String,
  pub impact: ComponentImpact,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicUpdate {
  pub state: ReportState,
  pub message: String,
  pub created_at: DateTime<Utc>,
  pub edited_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicReport {
  pub id: Uuid,
  pub kind: ReportKind,
  pub title: String,
  pub state: ReportState,
  /// What it says each component suffers now; empty once it closed.
  pub components: Vec<PublicImpact>,
  /// Every component it ever named, for a closed report.
  pub affected: Vec<String>,
  /// Newest first.
  pub updates: Vec<PublicUpdate>,
  pub starts_at: Option<DateTime<Utc>>,
  pub ends_at: Option<DateTime<Utc>>,
  pub published_at: DateTime<Utc>,
  pub resolved_at: Option<DateTime<Utc>>,
  /// What the team learned, once it published a postmortem.
  pub postmortem: Option<String>,
  pub postmortem_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicStatus {
  pub slug: String,
  pub title: String,
  pub description: String,
  pub logo_url: Option<String>,
  /// The colour of its buttons, `#rrggbb`.
  pub accent: Option<String>,
  /// The time zone its days and times are shown in.
  pub timezone: String,
  /// Its verified custom domain, where readers' links point.
  pub domain: Option<String>,
  /// The worst component status.
  pub status: ComponentStatus,
  pub components: Vec<PublicComponent>,
  /// Incident reports open now, newest first.
  pub reports: Vec<PublicReport>,
  /// Maintenance scheduled or in progress, soonest first.
  pub maintenance: Vec<PublicReport>,
  /// Reports closed in the last 14 days, newest first.
  pub recent: Vec<PublicReport>,
  /// What readers may subscribe with.
  pub subscriptions: PublicSubscriptions,
  /// A preview of a page that is not published, for its organization.
  pub preview: bool,
  pub generated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicSubscriptions {
  pub email: bool,
  pub webhook: bool,
  pub feeds: bool,
}

const CACHE_FOR: Duration = Duration::from_secs(30);
const MAX_CACHE_ENTRIES: usize = 1_000;
const DOMAIN_CHECK_QUOTA: crate::limiter::Quota = crate::limiter::Quota {
  name: "domain_check",
  limit: 120,
  window: Duration::from_secs(60),
};

#[derive(Clone)]
struct CachedStatus {
  org_id: Uuid,
  cached_at: Instant,
  status: Arc<PublicStatus>,
}

/// Bounded per-replica cache of published status pages, invalidated per
/// organization on status/incident/project events.
#[derive(Default)]
pub struct StatusCache {
  entries: Mutex<FxHashMap<String, CachedStatus>>,
}

impl StatusCache {
  #[must_use]
  pub fn get(&self, key: &str) -> Option<Arc<PublicStatus>> {
    let entries = self.entries.lock();
    let entry = entries.get(key)?;
    (entry.cached_at.elapsed() < CACHE_FOR).then(|| entry.status.clone())
  }

  pub fn insert(&self, key: String, org_id: Uuid, status: Arc<PublicStatus>) {
    let mut entries = self.entries.lock();
    if entries.len() >= MAX_CACHE_ENTRIES && !entries.contains_key(&key) {
      entries.retain(|_, entry| entry.cached_at.elapsed() < CACHE_FOR);
      if entries.len() >= MAX_CACHE_ENTRIES
        && let Some(oldest) = entries
          .iter()
          .min_by_key(|(_, entry)| entry.cached_at)
          .map(|(k, _)| k.clone())
      {
        entries.remove(&oldest);
      }
    }
    entries.insert(
      key,
      CachedStatus {
        org_id,
        cached_at: Instant::now(),
        status,
      },
    );
  }

  /// Drops cached pages belonging to `org_id` alone so one tenant's updates
  /// never thrash another tenant's cache.
  pub fn invalidate_org(&self, org_id: Uuid) {
    self.entries.lock().retain(|_, entry| entry.org_id != org_id);
  }

  /// Clears every cached page (used only when the event stream lags).
  pub fn clear(&self) {
    self.entries.lock().clear();
  }
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PreviewQuery {
  /// Show the page as it would be published, published or not. Only for
  /// people and keys of the page's organization; never cached.
  #[serde(default)]
  pub preview: bool,
}

/// Whether `actor` belongs to `org` other than as a guest: a page speaks
/// for the whole organization, so a guest previews nothing.
async fn member_of(state: &AppState, actor: &Actor, org: Uuid) -> ApiResult<bool> {
  Ok(match actor {
    Actor::User { user_id, .. } => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM memberships WHERE org_id = $1 AND user_id = $2
                        AND role <> 'guest' AND suspended_at IS NULL) AS "e!""#,
        org,
        user_id,
      )
      .fetch_one(&state.db)
      .await?
    },
    Actor::ApiKey { org_id, role, .. } => *org_id == org && *role != ferricheck_core::Role::Guest,
    Actor::Share { .. } => false,
    Actor::Agent { .. } => crate::auth::agent_standings(state, actor, None)
      .await?
      .into_iter()
      .any(|held| {
        held.org_id == org
          && held
            .held
            .is_ok_and(|standing| standing.role != ferricheck_core::Role::Guest)
      }),
  })
}

/// Where a page's logo is served, changing whenever the logo does so it
/// can be cached for good.
pub(crate) fn logo_path(slug: &str, updated: DateTime<Utc>) -> String {
  format!("/api/v1/public/status/{slug}/logo?v={}", updated.timestamp_millis())
}

/// The page `key` names, by slug or as `~` and its verified custom domain
/// (`~status.example.com`, how the web app asks by host): published, or
/// with `preview` any page of the caller's organization.
async fn page_for(state: &AppState, key: &str, preview: bool, parts: &mut Parts) -> ApiResult<(Uuid, Uuid)> {
  let domain = key.strip_prefix('~').map(str::to_ascii_lowercase);
  let page = sqlx::query!(
    r#"SELECT id, org_id, published FROM status_pages
       WHERE CASE WHEN $2::text IS NULL THEN slug = $1
                  ELSE custom_domain = $2 AND domain_verified_at IS NOT NULL END"#,
    key,
    domain,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("status page"))?;
  if !preview {
    return if page.published {
      Ok((page.id, page.org_id))
    } else {
      Err(ApiError::NotFound("status page"))
    };
  }
  let Ok(Auth(actor)) = Auth::from_request_parts(parts, state).await else {
    return Err(ApiError::NotFound("status page"));
  };
  if !member_of(state, &actor, page.org_id).await? {
    return Err(ApiError::NotFound("status page"));
  }
  // A preview is member access, held to the organization's allowlist.
  let ip = crate::auth::client_ip(parts, state);
  let exempt = matches!(actor, Actor::ApiKey { agent_run: Some(_), .. });
  if !exempt && !crate::network::admits(state, page.org_id, ip).await? {
    crate::network::outside(state, parts, &actor, page.org_id, ip).await?;
  }
  Ok((page.id, page.org_id))
}

fn cached<T: Serialize>(body: &T, preview: bool) -> Response {
  let control = if preview {
    "private, no-store"
  } else {
    "public, max-age=30, stale-while-revalidate=60"
  };
  ([(header::CACHE_CONTROL, control)], Json(body)).into_response()
}

/// Get a published status page.
///
/// The data behind a published status page. Cached for 30 seconds, here and
/// by any CDN in front, because a status page sees its traffic during outages.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}", tag = "status-pages", params(("slug" = String, Path), PreviewQuery),
  responses((status = 200, body = PublicStatus)))]
async fn public_page(
  State(state): State<AppState>,
  Path(slug): Path<String>,
  Query(query): Query<PreviewQuery>,
  mut parts: Parts,
) -> ApiResult<Response> {
  if !query.preview
    && let Some(status) = state.status_cache.get(&slug)
  {
    return Ok(cached(&*status, false));
  }
  let (page, org_id) = page_for(&state, &slug, query.preview, &mut parts).await?;
  let status = Arc::new(build(&state, page, query.preview).await?);
  if !query.preview {
    state.status_cache.insert(slug, org_id, status.clone());
  }
  Ok(cached(&*status, query.preview))
}

/// Get a status page's history.
///
/// The page's closed reports, newest first, a page at a time.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}/history", tag = "status-pages",
  params(("slug" = String, Path), PreviewQuery, Cursor), responses((status = 200, body = Page<PublicReport>)))]
async fn public_history(
  State(state): State<AppState>,
  Path(slug): Path<String>,
  Query(query): Query<PreviewQuery>,
  Query(cursor): Query<Cursor>,
  mut parts: Parts,
) -> ApiResult<Response> {
  let (page, _) = page_for(&state, &slug, query.preview, &mut parts).await?;
  let ids = sqlx::query_scalar!(
    r#"SELECT id FROM status_reports WHERE page_id = $1 AND NOT draft AND resolved_at IS NOT NULL AND id < $2
       ORDER BY id DESC LIMIT $3"#,
    page,
    cursor.before(),
    cursor.limit() + 1,
  )
  .fetch_all(&state.db)
  .await?;
  let reports = public_reports(&state, &ids).await?;
  Ok(cached(
    &Page::from_overfetch(reports, cursor.limit(), |report| report.id),
    query.preview,
  ))
}

/// Get a published report.
///
/// One published report of the page, with every update: what an email or
/// a feed links to.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}/reports/{id}", tag = "status-pages",
  params(("slug" = String, Path), ("id" = Uuid, Path), PreviewQuery), responses((status = 200, body = PublicReport)))]
async fn public_report(
  State(state): State<AppState>,
  Path((slug, id)): Path<(String, Uuid)>,
  Query(query): Query<PreviewQuery>,
  mut parts: Parts,
) -> ApiResult<Response> {
  let (page, _) = page_for(&state, &slug, query.preview, &mut parts).await?;
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_reports WHERE id = $1 AND page_id = $2 AND NOT draft) AS "e!""#,
    id,
    page,
  )
  .fetch_one(&state.db)
  .await?;
  if !found {
    return Err(ApiError::NotFound("status report"));
  }
  let report = public_reports(&state, &[id])
    .await?
    .pop()
    .ok_or(ApiError::NotFound("status report"))?;
  Ok(cached(&report, query.preview))
}

/// Get a published page's logo.
///
/// The page's logo. Its address changes with the logo, so it is cached for
/// good; an SVG is sandboxed so it can never run as a document here.
#[utoipa::path(get, path = "/api/v1/public/status/{slug}/logo", tag = "status-pages",
  params(("slug" = String, Path), PreviewQuery), responses((status = 200, content_type = "image/*")))]
async fn public_logo(
  State(state): State<AppState>,
  Path(slug): Path<String>,
  Query(query): Query<PreviewQuery>,
  mut parts: Parts,
) -> ApiResult<Response> {
  let (page, _) = page_for(&state, &slug, query.preview, &mut parts).await?;
  let logo = sqlx::query!(
    r#"SELECT logo AS "logo!", logo_type AS "logo_type!" FROM status_pages WHERE id = $1 AND logo IS NOT NULL"#,
    page
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("logo"))?;
  let control = if query.preview {
    "private, no-store"
  } else {
    "public, max-age=31536000, immutable"
  };
  Ok(
    (
      [
        (header::CONTENT_TYPE, logo.logo_type),
        (header::CACHE_CONTROL, control.to_owned()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (
          header::CONTENT_SECURITY_POLICY,
          "default-src 'none'; style-src 'unsafe-inline'; sandbox".to_owned(),
        ),
      ],
      logo.logo,
    )
      .into_response(),
  )
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DomainQuery {
  pub domain: String,
}

/// Check a custom domain.
///
/// 200 when `domain` is the verified custom domain of a published page,
/// 404 otherwise: what a TLS proxy issuing certificates on demand (Caddy's
/// `ask`) calls before it requests one.
#[utoipa::path(get, path = "/api/v1/public/domains/check", tag = "status-pages", params(DomainQuery),
  responses((status = 200), (status = 404)))]
async fn domain_check(
  State(state): State<AppState>,
  Query(query): Query<DomainQuery>,
  parts: Parts,
) -> ApiResult<http::StatusCode> {
  let caller = crate::auth::client_ip(&parts, &state).map_or_else(|| "unknown".to_owned(), |ip| ip.to_string());
  let decision = crate::limiter::take(&state.db, &[(format!("domain_check:{caller}"), DOMAIN_CHECK_QUOTA)]).await?;
  if !decision.allowed {
    return Err(ApiError::RateLimited(decision.retry_after));
  }
  let domain = query.domain.trim().trim_end_matches('.').to_ascii_lowercase();
  let served = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_pages
                      WHERE custom_domain = $1 AND domain_verified_at IS NOT NULL AND published) AS "e!""#,
    domain
  )
  .fetch_one(&state.db)
  .await?;
  if served {
    Ok(http::StatusCode::OK)
  } else {
    Err(ApiError::NotFound("domain"))
  }
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> ApiResult<T> {
  serde_json::from_value(serde_json::Value::String(text.to_owned()))
    .map_err(|error| ApiError::Internal(anyhow::anyhow!("unreadable value {text}: {error}")))
}

/// The published reports `ids` names, in that order, with their updates.
pub(crate) async fn public_reports(state: &AppState, ids: &[Uuid]) -> ApiResult<Vec<PublicReport>> {
  let rows = sqlx::query!(
    r#"SELECT r.id, r.kind, r.title, r.state, r.starts_at, r.ends_at, r.published_at AS "published_at!", r.resolved_at,
              r.postmortem, r.postmortem_at
       FROM status_reports r WHERE r.id = ANY($1) AND NOT r.draft"#,
    ids,
  )
  .fetch_all(&state.db)
  .await?;
  let impacts = sqlx::query!(
    r#"SELECT rc.report_id, sc.name, rc.impact FROM status_report_components rc
       JOIN status_components sc ON sc.id = rc.component_id
       WHERE rc.report_id = ANY($1) ORDER BY sc.position"#,
    ids,
  )
  .fetch_all(&state.db)
  .await?;
  // What a report ever named, and what announced maintenance plans to take
  // down before it starts.
  let affected = sqlx::query!(
    r#"SELECT x.report_id AS "report_id!", sc.name FROM (
         SELECT ph.report_id, ph.component_id FROM status_component_phases ph WHERE ph.report_id = ANY($1)
         UNION
         SELECT r.id, m.component_id FROM status_reports r
         JOIN maintenance_announcement_components m ON m.announcement_id = r.announcement_id
         WHERE r.id = ANY($1)) x
       JOIN status_components sc ON sc.id = x.component_id
       GROUP BY x.report_id, sc.name, sc.position ORDER BY sc.position"#,
    ids,
  )
  .fetch_all(&state.db)
  .await?;
  let updates = sqlx::query!(
    r#"SELECT report_id, state, message, created_at, edited_at FROM status_report_updates
       WHERE report_id = ANY($1) ORDER BY id DESC"#,
    ids,
  )
  .fetch_all(&state.db)
  .await?;
  let mut by_id: FxHashMap<Uuid, PublicReport> = FxHashMap::default();
  for row in rows {
    by_id.insert(
      row.id,
      PublicReport {
        id: row.id,
        kind: parse(&row.kind)?,
        title: row.title,
        state: parse(&row.state)?,
        components: impacts
          .iter()
          .filter(|i| i.report_id == row.id)
          .filter_map(|i| {
            i.impact.parse().ok().map(|impact| PublicImpact {
              name: i.name.clone(),
              impact,
            })
          })
          .collect(),
        affected: affected
          .iter()
          .filter(|a| a.report_id == row.id)
          .map(|a| a.name.clone())
          .collect(),
        updates: updates
          .iter()
          .filter(|u| u.report_id == row.id)
          .filter_map(|u| {
            parse::<ReportState>(&u.state).ok().map(|state| PublicUpdate {
              state,
              message: u.message.clone(),
              created_at: u.created_at,
              edited_at: u.edited_at,
            })
          })
          .collect(),
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        published_at: row.published_at,
        resolved_at: row.resolved_at,
        postmortem: row.postmortem_at.map(|_| row.postmortem.clone()),
        postmortem_at: row.postmortem_at,
      },
    );
  }
  Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

struct Phase {
  component: Uuid,
  report: Uuid,
  title: String,
  impact: ComponentImpact,
  start: DateTime<Utc>,
  end: Option<DateTime<Utc>>,
}

async fn build(state: &AppState, page: Uuid, preview: bool) -> ApiResult<PublicStatus> {
  let row = sqlx::query!(
    r#"SELECT slug, title, description, email_subscriptions, webhook_subscriptions, feeds, logo_updated_at, accent,
              timezone, CASE WHEN domain_verified_at IS NOT NULL THEN custom_domain END AS domain,
              clock_timestamp() AS "now!"
       FROM status_pages WHERE id = $1"#,
    page
  )
  .fetch_one(&state.db)
  .await?;
  // The database's clock, which stamped every phase and report read below:
  // this server's own may run behind it, and a report published a moment
  // ago would then start in the future and be left out of today.
  let now = row.now;
  let components = components(state, page, &row.timezone, now).await?;
  let status = components
    .iter()
    .map(|c| c.status)
    .max_by_key(|s| s.rank())
    .unwrap_or(ComponentStatus::Operational);
  let open = sqlx::query_scalar!(
    r#"SELECT id FROM status_reports WHERE page_id = $1 AND NOT draft AND kind = 'incident' AND resolved_at IS NULL
       ORDER BY id DESC"#,
    page
  )
  .fetch_all(&state.db)
  .await?;
  let maintenance = sqlx::query_scalar!(
    r#"SELECT id FROM status_reports WHERE page_id = $1 AND NOT draft AND kind = 'maintenance' AND resolved_at IS NULL
       ORDER BY starts_at NULLS LAST, id"#,
    page
  )
  .fetch_all(&state.db)
  .await?;
  let recent = sqlx::query_scalar!(
    r#"SELECT id FROM status_reports WHERE page_id = $1 AND NOT draft AND resolved_at > now() - interval '14 days'
       ORDER BY id DESC LIMIT 50"#,
    page
  )
  .fetch_all(&state.db)
  .await?;
  Ok(PublicStatus {
    logo_url: row.logo_updated_at.map(|at| logo_path(&row.slug, at)),
    slug: row.slug,
    title: row.title,
    description: row.description,
    accent: row.accent,
    timezone: row.timezone,
    domain: row.domain,
    status,
    components,
    reports: public_reports(state, &open).await?,
    maintenance: public_reports(state, &maintenance).await?,
    recent: public_reports(state, &recent).await?,
    subscriptions: PublicSubscriptions {
      email: row.email_subscriptions,
      webhook: row.webhook_subscriptions,
      feeds: row.feeds,
    },
    preview,
    generated_at: now,
  })
}

/// The last 90 days in `timezone`, oldest first, each with the instant it
/// starts, and the instant the next one would: days around a change of
/// clocks are 23 or 25 hours long.
async fn local_days(state: &AppState, timezone: &str) -> ApiResult<Vec<(NaiveDate, DateTime<Utc>)>> {
  let back = i32::try_from(DAYS).unwrap_or(90) - 1;
  Ok(
    sqlx::query!(
      r#"SELECT d::date AS "day!", (d::date::timestamp AT TIME ZONE $1) AS "start!"
         FROM generate_series((now() AT TIME ZONE $1)::date - $2::int, (now() AT TIME ZONE $1)::date + 1, '1 day') d"#,
      timezone,
      back,
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.day, row.start))
    .collect(),
  )
}

/// The page's components with their status now and their 90 days.
async fn components(
  state: &AppState,
  page: Uuid,
  timezone: &str,
  now: DateTime<Utc>,
) -> ApiResult<Vec<PublicComponent>> {
  let calendar = local_days(state, timezone).await?;
  let since = calendar.first().map_or(now, |(_, start)| *start);
  let components = sqlx::query!(
    r#"SELECT sc.id, sc.name, sc.description, sc.group_name, sc.created_at
       FROM status_components sc
       WHERE sc.page_id = $1
         AND (NOT EXISTS (SELECT 1 FROM status_component_checks cc WHERE cc.component_id = sc.id) OR EXISTS (
           SELECT 1 FROM status_component_checks cc JOIN checks c ON c.id = cc.check_id
           JOIN projects p ON p.id = c.project_id WHERE cc.component_id = sc.id AND p.deleted_at IS NULL))
       ORDER BY sc.position"#,
    page
  )
  .fetch_all(&state.db)
  .await?;
  let phases: Vec<Phase> = sqlx::query!(
    r#"SELECT ph.component_id, ph.report_id, r.title, ph.impact, ph.started_at, ph.ended_at
       FROM status_component_phases ph JOIN status_reports r ON r.id = ph.report_id
       JOIN status_components sc ON sc.id = ph.component_id
       WHERE sc.page_id = $1 AND (ph.ended_at IS NULL OR ph.ended_at > $2)"#,
    page,
    since,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .filter_map(|row| {
    row.impact.parse().ok().map(|impact| Phase {
      component: row.component_id,
      report: row.report_id,
      title: row.title,
      impact,
      start: row.started_at,
      end: row.ended_at,
    })
  })
  .collect();
  let components: Vec<PublicComponent> = components
    .into_iter()
    .map(|component| {
      let mine: Vec<&Phase> = phases.iter().filter(|p| p.component == component.id).collect();
      let current = mine
        .iter()
        .filter(|p| p.end.is_none())
        .map(|p| p.impact)
        .max_by_key(|impact| impact.rank());
      let (days, uptime_90d) = history(&mine, component.created_at, now, &calendar);
      PublicComponent {
        id: component.id,
        name: component.name,
        description: component.description,
        group_name: component.group_name,
        status: ComponentStatus::of(current),
        uptime_90d,
        days,
      }
    })
    .collect();
  Ok(components)
}

/// A component's days in `calendar` (each day with when it starts, and one
/// more for when the last ends), oldest first, and its uptime over them:
/// each instant counts against it by the worst impact any report gave it
/// then (a major outage fully, a partial outage 30%), and days before it
/// existed have no uptime.
fn history(
  phases: &[&Phase],
  created: DateTime<Utc>,
  now: DateTime<Utc>,
  calendar: &[(NaiveDate, DateTime<Utc>)],
) -> (Vec<DayUptime>, Option<f64>) {
  let (mut total, mut down) = (0.0_f64, 0.0_f64);
  let days = calendar
    .windows(2)
    .map(|pair| {
      let ((day, midnight), (_, next)) = (pair[0], pair[1]);
      let end = next.min(now);
      let start = midnight.max(created);
      if end <= start {
        return DayUptime {
          day,
          uptime: None,
          reports: Vec::new(),
        };
      }
      let lost = downtime(phases, start, end, now);
      let length = millis(start, end);
      total += length;
      down += lost;
      let mut reports: Vec<DayReport> = Vec::new();
      for phase in phases.iter().filter(|p| p.start < end && p.end.unwrap_or(now) > start) {
        match reports.iter_mut().find(|r| r.id == phase.report) {
          Some(seen) if phase.impact.rank() > seen.impact.rank() => seen.impact = phase.impact,
          Some(_) => {},
          None => reports.push(DayReport {
            id: phase.report,
            title: phase.title.clone(),
            impact: phase.impact,
          }),
        }
      }
      DayUptime {
        day,
        uptime: Some(100.0 * (1.0 - lost / length)),
        reports,
      }
    })
    .collect();
  let uptime = (total > 0.0).then(|| 100.0 * (1.0 - down / total));
  (days, uptime)
}

/// Milliseconds from `from` to `to`, as a float for ratios.
fn millis(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
  let ms = (to - from).num_milliseconds();
  // A span of a day at most, well inside f64's exact integers.
  f64::from(u32::try_from(ms).unwrap_or(u32::MAX))
}

/// Milliseconds of `[start, end)` lost, weighting each instant by the worst
/// impact of the phases covering it, so overlapping reports count once.
fn downtime(phases: &[&Phase], start: DateTime<Utc>, end: DateTime<Utc>, now: DateTime<Utc>) -> f64 {
  let clipped: Vec<(DateTime<Utc>, DateTime<Utc>, f64)> = phases
    .iter()
    .filter(|p| p.impact.downtime() > 0.0)
    .map(|p| (p.start.max(start), p.end.unwrap_or(now).min(end), p.impact.downtime()))
    .filter(|(from, to, _)| from < to)
    .collect();
  let mut edges: Vec<DateTime<Utc>> = clipped.iter().flat_map(|(from, to, _)| [*from, *to]).collect();
  edges.sort_unstable();
  edges.dedup();
  edges
    .windows(2)
    .map(|pair| {
      let worst = clipped
        .iter()
        .filter(|(from, to, _)| *from <= pair[0] && *to >= pair[1])
        .map(|(_, _, weight)| *weight)
        .fold(0.0, f64::max);
      worst * millis(pair[0], pair[1])
    })
    .sum()
}

#[cfg(test)]
mod tests {
  use chrono::TimeZone;

  use super::*;

  fn at(hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 1, hour, 0, 0).unwrap()
  }

  fn phase(impact: ComponentImpact, from: u32, to: u32) -> Phase {
    Phase {
      component: Uuid::nil(),
      report: Uuid::now_v7(),
      title: "Card payments".to_owned(),
      impact,
      start: at(from),
      end: Some(at(to)),
    }
  }

  #[test]
  fn overlapping_reports_count_the_worst_impact_once() {
    let major = phase(ComponentImpact::MajorOutage, 1, 3);
    let partial = phase(ComponentImpact::PartialOutage, 2, 5);
    let lost = downtime(&[&major, &partial], at(0), at(10), at(12));
    let hour = 3_600_000.0;
    assert!((lost - (2.0 * hour + 2.0 * 0.3 * hour)).abs() < 1.0, "{lost}");
  }

  #[test]
  fn degraded_and_maintenance_cost_no_uptime() {
    let degraded = phase(ComponentImpact::Degraded, 1, 3);
    let maintenance = phase(ComponentImpact::Maintenance, 4, 6);
    assert!(downtime(&[&degraded, &maintenance], at(0), at(10), at(12)).abs() < f64::EPSILON);
  }

  fn dummy_status(slug: &str) -> Arc<PublicStatus> {
    Arc::new(PublicStatus {
      slug: slug.to_owned(),
      title: slug.to_owned(),
      description: String::new(),
      logo_url: None,
      accent: None,
      timezone: "UTC".to_owned(),
      domain: None,
      status: ComponentStatus::Operational,
      components: Vec::new(),
      reports: Vec::new(),
      maintenance: Vec::new(),
      recent: Vec::new(),
      subscriptions: PublicSubscriptions {
        email: false,
        webhook: false,
        feeds: false,
      },
      preview: false,
      generated_at: Utc::now(),
    })
  }

  #[test]
  fn status_cache_scopes_invalidation_per_org_and_bounds_entries() {
    let cache = StatusCache::default();
    let org_a = Uuid::now_v7();
    let org_b = Uuid::now_v7();
    cache.insert("page-a".to_owned(), org_a, dummy_status("page-a"));
    cache.insert("page-b".to_owned(), org_b, dummy_status("page-b"));

    cache.invalidate_org(org_a);
    assert!(cache.get("page-a").is_none());
    assert!(cache.get("page-b").is_some());

    // Bounded at MAX_CACHE_ENTRIES.
    for i in 0..(MAX_CACHE_ENTRIES + 25) {
      let key = format!("p-{i}");
      cache.insert(key.clone(), org_b, dummy_status(&key));
    }
    assert!(cache.entries.lock().len() <= MAX_CACHE_ENTRIES);
  }
}
