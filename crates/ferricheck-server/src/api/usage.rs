//! Metered usage, as the meter rolled it up: worker time on the pools
//! ferricheck operates (what is billed), concurrency on the organization's
//! own pools, sessions against the plan's limit, and results counted.

use axum::Json;
use axum::extract::{Query, State};
use chrono::{Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_DAYS: i64 = 400;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(metered))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Period {
  /// The first day, in UTC; the first of this month when left out.
  pub from: Option<NaiveDate>,
  /// The last day, included; today when left out.
  pub to: Option<NaiveDate>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KindUsage {
  pub kind: String,
  /// Empty for work without a browser.
  pub browser: String,
  pub public: bool,
  pub worker_seconds: i64,
  pub jobs: i64,
  /// Deliveries the platform lost or could not run; never billed.
  pub platform_jobs: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolUsage {
  pub location_id: Uuid,
  /// Absent once the pool is deleted; its usage stays.
  pub slug: Option<String>,
  pub name: Option<String>,
  pub public: bool,
  pub worker_seconds: i64,
  pub jobs: i64,
  /// The most jobs this organization ran at once there in any hour.
  pub peak_slots: i32,
  /// Slots held on average over the period, weighted by time.
  pub average_slots: f64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayUsage {
  pub day: NaiveDate,
  /// Billed worker time on ferricheck's pools.
  pub worker_seconds: i64,
  /// Slot-hours held on the organization's own pools.
  pub private_slot_hours: f64,
  pub runs: i64,
  pub test_results: i64,
  pub peak_sessions: i32,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeteredUsage {
  pub from: NaiveDate,
  pub to: NaiveDate,
  /// Worker time on ferricheck-operated pools: what is billed.
  pub public_worker_seconds: i64,
  pub public_jobs: i64,
  /// Deliveries the platform lost or could not run, on any pool; never
  /// billed.
  pub platform_jobs: i64,
  pub runs: i64,
  pub test_results: i64,
  /// The most browser sessions open at once in any hour, against the
  /// plan's `maxSessions`.
  pub peak_sessions: i32,
  pub open_sessions: i64,
  pub max_sessions: i64,
  pub by_kind: Vec<KindUsage>,
  pub pools: Vec<PoolUsage>,
  pub days: Vec<DayUsage>,
}

fn period(given: &Period) -> ApiResult<(NaiveDate, NaiveDate)> {
  let today = Utc::now().date_naive();
  let to = given.to.unwrap_or(today);
  let from = given.from.unwrap_or_else(|| to.with_day(1).unwrap_or(to));
  if from > to {
    return Err(ApiError::invalid("from", "the period starts after it ends"));
  }
  if (to - from).num_days() >= MAX_DAYS {
    return Err(ApiError::invalid("from", format!("at most {MAX_DAYS} days at once")));
  }
  Ok((from, to))
}

/// Usage over a period of whole UTC days, from the hourly rollups the
/// meter writes; the current hour shows once the meter has counted it.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/usage/metered", tag = "organizations",
  params(("org" = String, Path), Period), responses((status = 200, body = MeteredUsage)))]
async fn metered(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(given): Query<Period>,
) -> ApiResult<Json<MeteredUsage>> {
  let (from, to) = period(&given)?;
  let org = access.org_id;
  let by_kind = sqlx::query_as!(
    KindUsage,
    r#"SELECT kind, browser, public, (sum(worker_ms) / 1000)::bigint AS "worker_seconds!",
              sum(jobs)::bigint AS "jobs!", sum(platform_jobs)::bigint AS "platform_jobs!"
       FROM usage_hourly
       WHERE org_id = $1 AND hour >= $2::date AND hour < $3::date + 1
       GROUP BY kind, browser, public ORDER BY public DESC, kind, browser"#,
    org,
    from,
    to,
  )
  .fetch_all(&state.db)
  .await?;
  let pools = pools(&state, org, from, to).await?;
  let days = days(&state, org, from, to).await?;
  let sessions = sqlx::query!(
    r#"SELECT o.plan,
              (SELECT count(*) FROM browser_sessions s WHERE s.org_id = o.id AND s.status IN ('queued', 'starting', 'active'))
                AS "open!"
       FROM organizations o WHERE o.id = $1"#,
    org
  )
  .fetch_one(&state.db)
  .await?;
  let public = by_kind.iter().filter(|usage| usage.public);
  Ok(Json(MeteredUsage {
    from,
    to,
    public_worker_seconds: public.clone().map(|usage| usage.worker_seconds).sum(),
    public_jobs: public.map(|usage| usage.jobs).sum(),
    platform_jobs: by_kind.iter().map(|usage| usage.platform_jobs).sum(),
    runs: days.iter().map(|day| day.runs).sum(),
    test_results: days.iter().map(|day| day.test_results).sum(),
    peak_sessions: days.iter().map(|day| day.peak_sessions).max().unwrap_or(0),
    open_sessions: sessions.open,
    max_sessions: crate::plans::limits(&sessions.plan).max_sessions,
    by_kind,
    pools,
    days,
  }))
}

async fn pools(state: &AppState, org: Uuid, from: NaiveDate, to: NaiveDate) -> ApiResult<Vec<PoolUsage>> {
  Ok(
    sqlx::query_as!(
      PoolUsage,
      r#"WITH period AS (
           SELECT $2::date::timestamptz AS start, least($3::date + 1, now()) AS stop
         ),
         work AS (
           SELECT location_id, bool_or(public) AS public, (sum(worker_ms) / 1000)::bigint AS worker_seconds,
                  sum(jobs)::bigint AS jobs
           FROM usage_hourly, period p
           WHERE org_id = $1 AND hour >= p.start AND hour < $3::date + 1
           GROUP BY location_id
         ),
         held AS (
           SELECT location_id, bool_or(public) AS public, max(peak_slots) AS peak_slots, sum(slot_ms) AS slot_ms
           FROM usage_pool_hourly, period p
           WHERE org_id = $1 AND hour >= p.start AND hour < $3::date + 1
           GROUP BY location_id
         )
         SELECT coalesce(w.location_id, h.location_id) AS "location_id!", l.slug AS "slug?", l.name AS "name?",
                coalesce(w.public, h.public) AS "public!", coalesce(w.worker_seconds, 0) AS "worker_seconds!",
                coalesce(w.jobs, 0) AS "jobs!", coalesce(h.peak_slots, 0) AS "peak_slots!",
                coalesce(h.slot_ms::float8 / greatest(extract(epoch FROM p.stop - p.start) * 1000, 1), 0)
                  AS "average_slots!"
         FROM work w FULL JOIN held h ON h.location_id = w.location_id
         CROSS JOIN period p
         LEFT JOIN locations l ON l.id = coalesce(w.location_id, h.location_id)
         ORDER BY 4 DESC, 5 DESC"#,
      org,
      from,
      to,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

async fn days(state: &AppState, org: Uuid, from: NaiveDate, to: NaiveDate) -> ApiResult<Vec<DayUsage>> {
  Ok(
    sqlx::query_as!(
      DayUsage,
      r#"SELECT d.day::date AS "day!",
                coalesce((SELECT sum(worker_ms) / 1000 FROM usage_hourly u
                          WHERE u.org_id = $1 AND u.public AND u.hour >= d.day AND u.hour < d.day + interval '1 day'),
                         0)::bigint AS "worker_seconds!",
                coalesce((SELECT sum(slot_ms) / 3600000.0 FROM usage_pool_hourly u
                          WHERE u.org_id = $1 AND NOT u.public AND u.hour >= d.day
                            AND u.hour < d.day + interval '1 day'), 0)::float8 AS "private_slot_hours!",
                coalesce(o.runs, 0) AS "runs!", coalesce(o.test_results, 0) AS "test_results!",
                coalesce(o.peak_sessions, 0) AS "peak_sessions!"
         FROM generate_series($2::date::timestamptz, $3::date::timestamptz, interval '1 day') AS d(day)
         LEFT JOIN LATERAL (
           SELECT sum(runs)::bigint AS runs, sum(test_results)::bigint AS test_results,
                  max(peak_sessions) AS peak_sessions
           FROM usage_org_hourly u WHERE u.org_id = $1 AND u.hour >= d.day AND u.hour < d.day + interval '1 day'
         ) o ON true
         ORDER BY d.day"#,
      org,
      from,
      to,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn periods_default_to_this_month_and_are_bounded() {
    let today = Utc::now().date_naive();
    let (from, to) = period(&Period { from: None, to: None }).unwrap();
    assert_eq!(to, today);
    assert_eq!(from.day(), 1);
    let backwards = Period {
      from: Some(today),
      to: today.pred_opt(),
    };
    assert!(period(&backwards).is_err());
    let long = Period {
      from: today.checked_sub_days(chrono::Days::new(500)),
      to: Some(today),
    };
    assert!(period(&long).is_err());
  }
}
