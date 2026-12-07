//! Metered usage, as the meter rolled it up: worker time on the pools
//! ferricheck operates (what is billed), concurrency on the organization's
//! own pools, sessions against the plan's limit, and results counted. Each
//! project's share is counted from its own checks, runs, sessions and suite
//! runs, since the meter rolls up by organization.

use axum::extract::State;
use chrono::DateTime;
use chrono::{Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::types::Page;
use crate::api::types::ProjectFacet;
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Query};
use crate::state::AppState;

const MAX_DAYS: i64 = 400;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(metered))
    .routes(routes!(by_project))
    .routes(routes!(project_usage))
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
  pub ai: AiUsage,
}

/// The model's work for the organization: failure explanations against the
/// plan's monthly count, the agent's cost against its monthly credit, and
/// both by feature over the period.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiUsage {
  /// Failures explained this calendar month (UTC) on ferricheck's key.
  pub explanations: i64,
  /// What the plan explains a calendar month.
  pub explanations_allowed: u32,
  /// The agent's model cost this billing period (the calendar month off a
  /// subscription) on ferricheck's key, in millionths of a dollar.
  pub agent_micros: i64,
  /// The agent's credit a billing period, in US cents.
  pub agent_credit_cents: u32,
  /// The part of the agent's cost past its credit that is billed.
  pub agent_billed_micros: i64,
  /// When the credit renews.
  pub agent_renews: DateTime<Utc>,
  /// The organization calls the model with its own Anthropic key, so
  /// none of its use is counted or metered.
  pub own_key: bool,
  /// Model calls the plan allows the organization an hour.
  pub calls_per_hour: u32,
  /// Over the period, by feature.
  pub features: Vec<AiFeatureUsage>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiFeatureUsage {
  /// `diagnosis`, `agent` or `triage`.
  pub feature: String,
  pub calls: i64,
  pub input_tokens: i64,
  pub output_tokens: i64,
  pub cache_read_tokens: i64,
  pub cache_write_tokens: i64,
  /// Millionths of a dollar.
  pub cost_micros: i64,
}

async fn ai_usage(state: &AppState, org: Uuid, plan: &str, from: NaiveDate, to: NaiveDate) -> ApiResult<AiUsage> {
  let features = sqlx::query_as!(
    AiFeatureUsage,
    r#"SELECT feature, count(*) AS "calls!", sum(input_tokens)::bigint AS "input_tokens!",
              sum(output_tokens)::bigint AS "output_tokens!", sum(cache_read_tokens)::bigint AS "cache_read_tokens!",
              sum(cache_write_tokens)::bigint AS "cache_write_tokens!", sum(cost_micros)::bigint AS "cost_micros!"
       FROM ai_calls WHERE org_id = $1 AND at >= $2::date AND at < $3::date + 1
       GROUP BY feature ORDER BY feature"#,
    org,
    from,
    to,
  )
  .fetch_all(&state.db)
  .await?;
  let explanations = sqlx::query_scalar!(
    r#"SELECT count(*) AS "explanations!" FROM ai_calls
       WHERE org_id = $1 AND feature = 'diagnosis' AND NOT own_key AND at >= date_trunc('month', now(), 'UTC')"#,
    org
  )
  .fetch_one(&state.db)
  .await?;
  let standing = crate::billing::meter::standing(state, org)
    .await?
    .ok_or(ApiError::NotFound("organization"))?;
  let legacy_own_key = sqlx::query_scalar!(
    r#"SELECT anthropic_key IS NOT NULL AS "own!" FROM organizations WHERE id = $1"#,
    org
  )
  .fetch_one(&state.db)
  .await?;
  // Static SQL with no user input; checked offline until `just prepare` refreshes `.sqlx/`.
  let has_org_ai_config: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM org_ai_config WHERE org_id = $1)")
    .bind(org)
    .fetch_one(&state.db)
    .await?;
  let own_key = legacy_own_key || has_org_ai_config;
  let limits = state.effective_limits(plan);
  let agent_credit_cents = if state.config.plans_active() {
    standing.agent.credit_cents
  } else {
    limits.agent_monthly_cents
  };
  Ok(AiUsage {
    explanations,
    explanations_allowed: limits.ai_monthly_calls,
    agent_micros: standing.agent.spent_micros,
    agent_credit_cents,
    agent_billed_micros: standing.agent.overage_micros,
    agent_renews: standing.period_end,
    own_key,
    calls_per_hour: limits.ai_calls_per_hour,
    features,
  })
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

/// Get metered usage.
///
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
  let ai = ai_usage(&state, org, &sessions.plan, from, to).await?;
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
    max_sessions: state.effective_limits(&sessions.plan).max_sessions,
    by_kind,
    pools,
    days,
    ai,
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

/// What one project used over a period.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUsage {
  pub project_id: Uuid,
  pub project_slug: String,
  pub project_name: String,
  /// Checks now, as the plan's limits count them.
  pub checks: i64,
  pub browser_checks: i64,
  pub runs: i64,
  /// Runs of checks that drive a browser: browser, performance,
  /// accessibility, audit, heap and webmcp.
  pub browser_runs: i64,
  /// What the runs took, added up.
  pub run_seconds: i64,
  pub sessions: i64,
  pub suite_runs: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUsageDay {
  pub day: NaiveDate,
  pub api_runs: i64,
  pub browser_runs: i64,
}

/// A project's usage over a period, beside the organization's whole, so
/// its share reads off the two.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUsageReport {
  pub from: NaiveDate,
  pub to: NaiveDate,
  pub project: ProjectUsage,
  /// Every project of the organization, added up, whoever may read them.
  pub organization: UsageTotals,
  pub days: Vec<ProjectUsageDay>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
  pub checks: i64,
  pub runs: i64,
  pub run_seconds: i64,
  pub sessions: i64,
}

/// The usage of `projects` (every live one of the organization when
/// `None`) from the first day to the last, included.
async fn usage_of(
  state: &AppState,
  org: Uuid,
  projects: Option<&[Uuid]>,
  from: NaiveDate,
  to: NaiveDate,
) -> ApiResult<Vec<ProjectUsage>> {
  let start = from.and_time(chrono::NaiveTime::MIN).and_utc();
  let stop: DateTime<Utc> = (to + chrono::Days::new(1)).and_time(chrono::NaiveTime::MIN).and_utc();
  if crate::engine::history::backfilled(&state.db).await? {
    // Every run is counted in its check's hourly rollups, which outlive
    // the runs: those check_stats_hourly judged and the rest.
    return Ok(
      sqlx::query_as!(
        ProjectUsage,
        r#"SELECT p.id AS project_id, p.slug AS project_slug, p.name AS project_name,
                  (SELECT count(*) FROM checks c WHERE c.project_id = p.id) AS "checks!",
                  (SELECT count(*) FROM checks c WHERE c.project_id = p.id
                     AND c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp'))
                    AS "browser_checks!",
                  coalesce(r.runs, 0)::bigint AS "runs!", coalesce(r.browser_runs, 0)::bigint AS "browser_runs!",
                  (coalesce(r.run_ms, 0) / 1000)::bigint AS "run_seconds!",
                  (SELECT count(*) FROM browser_sessions s
                   WHERE s.project_id = p.id AND s.created_at >= $3 AND s.created_at < $4) AS "sessions!",
                  (SELECT count(*) FROM suite_runs s
                   WHERE s.project_id = p.id AND s.created_at >= $3 AND s.created_at < $4) AS "suite_runs!"
           FROM projects p
           LEFT JOIN LATERAL (
             SELECT sum(h.runs) AS runs,
                    sum(h.runs) FILTER (
                      WHERE c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
                    ) AS browser_runs,
                    sum(h.duration_sum) AS run_ms
             FROM checks c CROSS JOIN LATERAL (
               SELECT s.runs, s.duration_sum FROM check_stats_hourly s
               WHERE s.check_id = c.id AND s.hour >= $3 AND s.hour < $4
               UNION ALL
               SELECT u.runs, u.duration_sum FROM check_unjudged_hourly u
               WHERE u.check_id = c.id AND u.hour >= $3 AND u.hour < $4
             ) h
             WHERE c.project_id = p.id
           ) r ON true
           WHERE p.org_id = $1 AND p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR p.id = ANY($2))
           ORDER BY coalesce(r.runs, 0) DESC, p.name"#,
        org,
        projects,
        start,
        stop,
      )
      .fetch_all(&state.db)
      .await?,
    );
  }
  Ok(
    sqlx::query_as!(
      ProjectUsage,
      r#"SELECT p.id AS project_id, p.slug AS project_slug, p.name AS project_name,
                (SELECT count(*) FROM checks c WHERE c.project_id = p.id) AS "checks!",
                (SELECT count(*) FROM checks c WHERE c.project_id = p.id
                   AND c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp'))
                  AS "browser_checks!",
                coalesce(r.runs, 0) AS "runs!", coalesce(r.browser_runs, 0) AS "browser_runs!",
                coalesce(r.run_seconds, 0) AS "run_seconds!",
                (SELECT count(*) FROM browser_sessions s
                 WHERE s.project_id = p.id AND s.created_at >= $3 AND s.created_at < $4) AS "sessions!",
                (SELECT count(*) FROM suite_runs s
                 WHERE s.project_id = p.id AND s.created_at >= $3 AND s.created_at < $4) AS "suite_runs!"
         FROM projects p
         LEFT JOIN LATERAL (
           SELECT count(*) AS runs,
                  count(*) FILTER (
                    WHERE c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
                  ) AS browser_runs,
                  (coalesce(sum(r.duration_ms), 0) / 1000)::bigint AS run_seconds
           FROM checks c JOIN runs r ON r.check_id = c.id
           WHERE c.project_id = p.id AND r.started_at >= $3 AND r.started_at < $4
         ) r ON true
         WHERE p.org_id = $1 AND p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR p.id = ANY($2))
         ORDER BY coalesce(r.runs, 0) DESC, p.name"#,
      org,
      projects,
      start,
      stop,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// Get usage by project.
///
/// Each project's share of the period, for every project the caller
/// reaches or those `project` names, the busiest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/usage/projects", tag = "organizations",
  params(crate::api::types::Cursor, ("org" = String, Path), Period, ProjectFacet), responses((status = 200, body = Page<ProjectUsage>)))]
async fn by_project(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(given): Query<Period>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<ProjectUsage>>> {
  let (from, to) = period(&given)?;
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(Page::after(
    usage_of(&state, access.org_id, within.projects(), from, to).await?,
    &cursor,
    |item| item.project_id,
  )))
}

/// Get a project's usage.
///
/// The project's usage over the period, its runs by day, and the
/// organization's totals to read its share against.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/usage", tag = "projects",
  params(("org" = String, Path), ("project" = String, Path), Period), responses((status = 200, body = ProjectUsageReport)))]
async fn project_usage(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(given): Query<Period>,
) -> ApiResult<Json<ProjectUsageReport>> {
  let (from, to) = period(&given)?;
  let every = usage_of(&state, access.org_id, None, from, to).await?;
  let organization = UsageTotals {
    checks: every.iter().map(|p| p.checks).sum(),
    runs: every.iter().map(|p| p.runs).sum(),
    run_seconds: every.iter().map(|p| p.run_seconds).sum(),
    sessions: every.iter().map(|p| p.sessions).sum(),
  };
  let project = every
    .into_iter()
    .find(|p| p.project_id == access.project_id)
    .ok_or(ApiError::NotFound("project"))?;
  let days = if crate::engine::history::backfilled(&state.db).await? {
    sqlx::query_as!(
      ProjectUsageDay,
      r#"SELECT d.day::date AS "day!",
                coalesce(
                  sum(h.runs) FILTER (
                    WHERE c.kind NOT IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
                  ), 0
                )::bigint AS "api_runs!",
                coalesce(
                  sum(h.runs) FILTER (
                    WHERE c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
                  ), 0
                )::bigint AS "browser_runs!"
         FROM generate_series($2::date::timestamptz, $3::date::timestamptz, interval '1 day') AS d(day)
         LEFT JOIN checks c ON c.project_id = $1
         LEFT JOIN LATERAL (
           SELECT s.runs FROM check_stats_hourly s
           WHERE s.check_id = c.id AND s.hour >= d.day AND s.hour < d.day + interval '1 day'
           UNION ALL
           SELECT u.runs FROM check_unjudged_hourly u
           WHERE u.check_id = c.id AND u.hour >= d.day AND u.hour < d.day + interval '1 day'
         ) h ON true
         GROUP BY d.day ORDER BY d.day"#,
      access.project_id,
      from,
      to,
    )
    .fetch_all(&state.db)
    .await?
  } else {
    sqlx::query_as!(
      ProjectUsageDay,
      r#"SELECT d.day::date AS "day!",
                count(r.id) FILTER (
                  WHERE c.kind NOT IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
                ) AS "api_runs!",
                count(r.id) FILTER (
                  WHERE c.kind IN ('browser', 'performance', 'accessibility', 'audit', 'heap', 'webmcp')
                ) AS "browser_runs!"
         FROM generate_series($2::date::timestamptz, $3::date::timestamptz, interval '1 day') AS d(day)
         LEFT JOIN runs r ON r.started_at >= d.day AND r.started_at < d.day + interval '1 day'
           AND r.check_id IN (SELECT id FROM checks WHERE project_id = $1)
         LEFT JOIN checks c ON c.id = r.check_id
         GROUP BY d.day ORDER BY d.day"#,
      access.project_id,
      from,
      to,
    )
    .fetch_all(&state.db)
    .await?
  };
  Ok(Json(ProjectUsageReport {
    from,
    to,
    project,
    organization,
    days,
  }))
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
