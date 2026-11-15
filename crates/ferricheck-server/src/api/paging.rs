//! Who an incident is paging and what reached them: its escalation runs and
//! its deliveries, for the incident page's Paging section.

use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::deliveries::{self, Delivery, DeliveryFilter};
use crate::api::types::Cursor;
use crate::auth::ProjectAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::notify::alerts::{Plan, PlanTarget};
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(paging))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Paging {
  /// One per route that covered the incident when it opened.
  pub runs: Vec<PagingRun>,
  /// Newest first; announcements, pages and webhook subscriptions alike.
  pub deliveries: Vec<Delivery>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PagingRun {
  pub id: Uuid,
  /// The escalation policy it pages by, as it was when the incident
  /// opened; null for a route straight to a channel.
  pub policy_name: Option<String>,
  pub steps: i32,
  /// The step it pages next, counted from 0; `steps` once it has paged them
  /// all.
  pub next_step: i16,
  /// Counted from 0; the policy starts again up to `repeat` times.
  pub round: i16,
  pub repeat: i16,
  /// When it pages next; null once it has nothing more to page or while
  /// acknowledged.
  pub due_at: Option<DateTime<Utc>>,
  /// Waiting for a mute or maintenance window to end.
  pub held: bool,
  /// Whom the next step pages, by name.
  pub next: Vec<String>,
  /// Why it stopped before its plan ran out, when something stopped it.
  pub stopped: Option<RunStop>,
}

#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
  /// The incident was attached to another, which pages for the outage.
  Attached,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunStop {
  pub reason: StopReason,
  /// The incident it was attached to.
  pub incident_id: Uuid,
  pub number: i32,
  pub title: String,
  /// Null when that incident is in a project the caller does not reach.
  pub project_slug: Option<String>,
}

/// Whom `targets` page, by name, with whoever is on call at `due_at`.
async fn names(state: &AppState, targets: &[PlanTarget], due_at: Option<DateTime<Utc>>) -> ApiResult<Vec<String>> {
  let mut next = Vec::new();
  let mut conn = state.db.acquire().await?;
  for target in targets.iter().copied() {
    let name = match target {
      PlanTarget::Channel(id) => {
        sqlx::query_scalar!("SELECT name FROM alert_channels WHERE id = $1", id)
          .fetch_optional(&mut *conn)
          .await?
      },
      PlanTarget::Member(id) => {
        sqlx::query_scalar!("SELECT name FROM users WHERE id = $1", id)
          .fetch_optional(&mut *conn)
          .await?
      },
      PlanTarget::Schedule(id) => {
        let schedule = sqlx::query_scalar!("SELECT name FROM on_call_schedules WHERE id = $1", id)
          .fetch_optional(&mut *conn)
          .await?
          .unwrap_or_default();
        let at = match due_at {
          Some(at) => at,
          None => crate::oncall::now(&mut conn).await?,
        };
        match crate::oncall::on_call_at(&mut conn, id, at).await? {
          Some(user) => sqlx::query_scalar!("SELECT name FROM users WHERE id = $1", user)
            .fetch_optional(&mut *conn)
            .await?
            .map(|person| format!("{person} ({schedule})")),
          None => Some(format!("nobody on call in {schedule}")),
        }
      },
      PlanTarget::Admins => Some("Owners and admins".to_owned()),
    };
    next.extend(name);
  }
  Ok(next)
}

/// Why a run stopped: the incident it was attached to, named only as far as
/// the caller reaches its project.
fn stop(
  access: &ProjectAccess,
  incident: Option<((Uuid, i32), String)>,
  project: Option<Uuid>,
  slug: Option<String>,
) -> Option<RunStop> {
  let ((incident_id, number), title) = incident?;
  let reached = project.is_some_and(|project| access.reachable().is_none_or(|reach| reach.contains(&project)));
  Some(RunStop {
    reason: StopReason::Attached,
    incident_id,
    number,
    title,
    project_slug: slug.filter(|_| reached),
  })
}

/// Get whom an incident paged.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/incidents/{id}/paging", tag = "alerting",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 200, body = Paging)))]
async fn paging(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Paging>> {
  let (_, _, incident) = path;
  let exists = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE id = $1 AND project_id = $2) AS "x!""#,
    incident,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if !exists {
    return Err(ApiError::NotFound("incident"));
  }
  let rows = sqlx::query!(
    r#"SELECT e.id, e.plan, e.round, e.next_step, e.due_at, e.held, e.stopped_for,
              s.number AS "stopped_number?", s.title AS "stopped_title?", s.project_id AS "stopped_project?",
              p.slug AS "stopped_project_slug?"
       FROM escalation_runs e
       LEFT JOIN incidents s ON s.id = e.stopped_for
       LEFT JOIN projects p ON p.id = s.project_id
       WHERE e.incident_id = $1 ORDER BY e.created_at, e.id"#,
    incident
  )
  .fetch_all(&state.db)
  .await?;
  let mut runs = Vec::with_capacity(rows.len());
  for row in rows {
    let plan: Plan = serde_json::from_value(row.plan).map_err(anyhow::Error::from)?;
    let targets = usize::try_from(row.next_step)
      .ok()
      .and_then(|step| plan.steps.get(step))
      .map(|step| step.targets.clone())
      .unwrap_or_default();
    let next = names(&state, &targets, row.due_at).await?;
    runs.push(PagingRun {
      id: row.id,
      policy_name: plan.policy_name.clone(),
      steps: i32::try_from(plan.steps.len()).unwrap_or(i32::MAX),
      next_step: row.next_step,
      round: row.round,
      repeat: plan.repeat,
      due_at: row.due_at,
      held: row.held,
      next,
      stopped: stop(
        &access,
        row.stopped_for.zip(row.stopped_number).zip(row.stopped_title),
        row.stopped_project,
        row.stopped_project_slug,
      ),
    });
  }
  let filter = DeliveryFilter {
    incident: Some(incident),
    ..DeliveryFilter::default()
  };
  let deliveries = deliveries::page(
    &state,
    access.org_id,
    &Cursor {
      before: None,
      limit: Some(100),
    },
    &filter,
    Some(&[access.project_id]),
    false,
    None,
  )
  .await?;
  Ok(Json(Paging { runs, deliveries }))
}
