//! What anyone may read about a published status page, without signing in.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{FromRequestParts, Path, Query, State};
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

use crate::auth::{Actor, Auth};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::notices::Notice;

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(public_page))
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
  pub id: Uuid,
  pub name: String,
  pub description: String,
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
  /// A preview of a page that is not published, for its organization.
  pub preview: bool,
  pub generated_at: DateTime<Utc>,
}

pub type StatusCache = Mutex<FxHashMap<String, (Instant, Arc<PublicStatus>)>>;
const CACHE_FOR: Duration = Duration::from_secs(30);

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PreviewQuery {
  /// Show the page as it would be published, published or not. Only for
  /// people and keys of the page's organization; never cached.
  #[serde(default)]
  pub preview: bool,
}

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
  if query.preview {
    let page = sqlx::query!("SELECT id, org_id FROM status_pages WHERE slug = $1", slug)
      .fetch_optional(&state.db)
      .await?
      .ok_or(ApiError::NotFound("status page"))?;
    let Ok(Auth(actor)) = Auth::from_request_parts(&mut parts, &state).await else {
      return Err(ApiError::NotFound("status page"));
    };
    if !member_of(&state, &actor, page.org_id).await? {
      return Err(ApiError::NotFound("status page"));
    }
    let status = build_public(&state, page.id, true).await?;
    return Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(status)).into_response());
  }
  if let Some((at, cached)) = state.status_cache.lock().get(&slug).cloned()
    && at.elapsed() < CACHE_FOR
  {
    return Ok(cached_response(&cached));
  }
  let id = sqlx::query_scalar!("SELECT id FROM status_pages WHERE slug = $1 AND published", slug)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound("status page"))?;
  let status = Arc::new(build_public(&state, id, false).await?);
  state.status_cache.lock().insert(slug, (Instant::now(), status.clone()));
  Ok(cached_response(&status))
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
    Actor::ApiKey { org_id, role, .. } | Actor::Agent { org_id, role, .. } => {
      *org_id == org && *role != ferricheck_core::Role::Guest
    },
  })
}

fn cached_response(status: &PublicStatus) -> Response {
  (
    [(header::CACHE_CONTROL, "public, max-age=30, stale-while-revalidate=60")],
    Json(status),
  )
    .into_response()
}

async fn build_public(state: &AppState, page: Uuid, preview: bool) -> ApiResult<PublicStatus> {
  let row = sqlx::query!("SELECT title, description FROM status_pages WHERE id = $1", page)
    .fetch_one(&state.db)
    .await?;
  let components = sqlx::query!(
    r#"SELECT sc.id, sc.name, sc.description, sc.group_name,
              coalesce((SELECT array_agg(c.id) FROM status_component_checks cc JOIN checks c ON c.id = cc.check_id
                        JOIN projects p ON p.id = c.project_id
                        WHERE cc.component_id = sc.id AND p.deleted_at IS NULL), '{}') AS "checks!",
              (SELECT CASE WHEN bool_or(s.status IN ('failed', 'error')) THEN 'outage'
                           WHEN bool_or(s.status = 'degraded') THEN 'degraded'
                           WHEN count(*) > 0 THEN 'operational' ELSE 'unknown' END
               FROM status_component_checks cc JOIN check_state s ON s.check_id = cc.check_id
               WHERE cc.component_id = sc.id) AS "status!"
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
  let checks: Vec<Uuid> = components.iter().flat_map(|c| c.checks.iter().copied()).collect();
  let history = daily_history(state, &checks).await?;
  let components: Vec<PublicComponent> = components
    .into_iter()
    .map(|component| {
      let (days, uptime_90d) = uptime(&history, &component.checks);
      PublicComponent {
        id: component.id,
        name: component.name,
        description: component.description,
        group_name: component.group_name,
        status: component.status,
        uptime_90d,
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
    page
  )
  .fetch_all(&state.db)
  .await?;
  Ok(PublicStatus {
    title: row.title,
    description: row.description,
    status,
    components,
    notices,
    preview,
    generated_at: Utc::now(),
  })
}

type History = FxHashMap<Uuid, FxHashMap<NaiveDate, (i64, i64)>>;

/// Judged runs and failures per check per UTC day over 90 days, leaving
/// out runs inside maintenance windows as the SLA report does.
async fn daily_history(state: &AppState, checks: &[Uuid]) -> ApiResult<History> {
  let days = sqlx::query!(
    r#"SELECT check_id, (hour AT TIME ZONE 'utc')::date AS "day!",
              sum(runs - maintenance_runs)::bigint AS "runs!", sum(failures - maintenance_failures)::bigint AS "failures!"
       FROM check_stats_hourly WHERE check_id = ANY($1) AND hour >= date_trunc('day', now() - interval '89 days')
       GROUP BY check_id, 2 ORDER BY 2"#,
    checks
  )
  .fetch_all(&state.db)
  .await?;
  let mut by_check: History = FxHashMap::default();
  for row in days {
    by_check
      .entry(row.check_id)
      .or_default()
      .insert(row.day, (row.runs, row.failures));
  }
  Ok(by_check)
}

/// A component's 90 days, oldest first, and its uptime over them.
fn uptime(history: &History, checks: &[Uuid]) -> (Vec<DayUptime>, Option<f64>) {
  let ratio = |runs: i64, failures: i64| -> Option<f64> {
    let runs = u32::try_from(runs).ok().filter(|&r| r > 0)?;
    let failures = u32::try_from(failures).unwrap_or(runs).min(runs);
    Some(100.0 * f64::from(runs - failures) / f64::from(runs))
  };
  let today = Utc::now().date_naive();
  let (mut runs, mut failures) = (0, 0);
  let days = (0..90_u64)
    .rev()
    .map(|back| {
      let day = today - chrono::Days::new(back);
      let (r, f) = checks
        .iter()
        .filter_map(|check| history.get(check).and_then(|h| h.get(&day)))
        .fold((0, 0), |(r, f), (runs, failures)| (r + runs, f + failures));
      runs += r;
      failures += f;
      DayUptime {
        day,
        uptime: ratio(r, f),
      }
    })
    .collect();
  (days, ratio(runs, failures))
}
