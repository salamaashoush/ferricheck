//! Maintenance told on status pages: a maintenance window announced on a
//! page becomes a maintenance report for each of its occurrences, which a
//! loop moves from scheduled to in progress to completed at the window's
//! times, telling subscribers at each step.

use std::time::Duration;

use axum::extract::State;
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
use crate::api::types::Page;
use crate::api::types::required;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

use super::changed;
use super::pages::{lock, visible};
use super::reports::{
  ComponentImpact, ImpactInput, NewReport, ReportKind, ReportState, Update, add_update, open_report,
};
use crate::extract::{Json, Path};

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_announcements, announce))
    .routes(routes!(update_announcement, stop_announcing))
}

const STARTED: &str = "The maintenance has begun.";
const COMPLETED: &str = "The maintenance is complete.";
const CANCELLED: &str = "This maintenance was cancelled.";

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Announcement {
  pub id: Uuid,
  pub window_id: Option<Uuid>,
  pub window_name: Option<String>,
  /// The project whose window it is; `null` for the organization's.
  pub project_slug: Option<String>,
  /// What readers see as the report's title.
  pub title: String,
  /// The first update, posted when it is announced.
  pub message: String,
  /// The components it takes down while it runs.
  pub component_ids: Vec<Uuid>,
  /// Whether subscribers hear of each step.
  pub notify: bool,
  /// The occurrence it tells now, or the next.
  pub starts_at: Option<DateTime<Utc>>,
  pub ends_at: Option<DateTime<Utc>>,
  /// The report telling that occurrence, until it completes.
  pub report_id: Option<Uuid>,
}

async fn announcements(state: &AppState, page: Uuid, id: Option<Uuid>) -> ApiResult<Vec<Announcement>> {
  Ok(
    sqlx::query_as!(
      Announcement,
      r#"SELECT a.id, a.window_id, w.name AS "window_name?", p.slug AS "project_slug?", a.title, a.message,
                coalesce((SELECT array_agg(c.component_id) FROM maintenance_announcement_components c
                          WHERE c.announcement_id = a.id), '{}') AS "component_ids!",
                a.notify, o.starts_at AS "starts_at?", o.ends_at AS "ends_at?",
                (SELECT r.id FROM status_reports r WHERE r.announcement_id = a.id AND r.resolved_at IS NULL
                 LIMIT 1) AS report_id
         FROM maintenance_announcements a
         LEFT JOIN maintenance_windows w ON w.id = a.window_id
         LEFT JOIN projects p ON p.id = w.project_id
         LEFT JOIN LATERAL maintenance_occurrence(w, now()) o ON w.id IS NOT NULL
         WHERE a.page_id = $1 AND ($2::uuid IS NULL OR a.id = $2)
         ORDER BY o.starts_at NULLS LAST, a.id"#,
      page,
      id,
    )
    .fetch_all(&state.db)
    .await?,
  )
}

/// List a page's maintenance announcements.
///
/// The maintenance windows announced on the page, soonest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/announcements", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Page<Announcement>)))]
async fn list_announcements(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<Page<Announcement>>> {
  let (_, page) = path;
  visible(&state, &access, page).await?;
  Ok(Json(Page::all(announcements(&state, page, None).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementInput {
  pub window_id: Uuid,
  pub title: String,
  pub message: String,
  #[serde(default)]
  pub component_ids: Vec<Uuid>,
  #[serde(default = "yes")]
  pub notify: bool,
}

const fn yes() -> bool {
  true
}

fn message(text: &str) -> ApiResult<String> {
  let text = text.trim();
  if text.is_empty() {
    return Err(ApiError::invalid("message", "say what your users should expect"));
  }
  if text.chars().count() > 5000 {
    return Err(ApiError::invalid("message", "at most 5000 characters"));
  }
  Ok(text.to_owned())
}

/// Replaces the components the announcement takes down, refusing any not on
/// its page.
async fn set_components(
  tx: &mut Transaction<'_, Postgres>,
  announcement: Uuid,
  page: Uuid,
  components: &[Uuid],
) -> ApiResult<()> {
  let mut ids = components.to_vec();
  ids.sort_unstable();
  ids.dedup();
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM status_components WHERE page_id = $1 AND id = ANY($2)"#,
    page,
    &ids,
  )
  .fetch_one(&mut **tx)
  .await?;
  if usize::try_from(found).unwrap_or(0) != ids.len() {
    return Err(ApiError::invalid(
      "componentIds",
      "one of the components is not on this page",
    ));
  }
  sqlx::query!(
    "DELETE FROM maintenance_announcement_components WHERE announcement_id = $1",
    announcement
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    r#"INSERT INTO maintenance_announcement_components (announcement_id, component_id)
       SELECT $1, unnest($2::uuid[])"#,
    announcement,
    &ids,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Announce a maintenance window.
///
/// Announces a maintenance window on the page: its next occurrence shows as
/// scheduled at once, and subscribers hear of it.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/announcements", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = AnnouncementInput,
  responses((status = 201, body = Announcement)))]
async fn announce(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<AnnouncementInput>,
) -> ApiResult<(StatusCode, Json<Announcement>)> {
  let (_, page) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let title = required("title", &input.title, 200)?;
  let text = message(&input.message)?;
  let window = sqlx::query!(
    r#"SELECT w.project_id, (w.recurrence = 'none' AND w.ends_at <= now()) AS "over!"
       FROM maintenance_windows w LEFT JOIN projects p ON p.id = w.project_id
       WHERE w.id = $1 AND w.org_id = $2 AND (p.id IS NULL OR p.deleted_at IS NULL)"#,
    input.window_id,
    access.org_id,
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|window| {
    window
      .project_id
      .is_none_or(|project| access.reachable().is_none_or(|reach| reach.contains(&project)))
  })
  .ok_or_else(|| ApiError::invalid("windowId", "no such maintenance window"))?;
  if window.over {
    return Err(ApiError::invalid("windowId", "that maintenance window is over"));
  }
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  let id = sqlx::query_scalar!(
    r#"INSERT INTO maintenance_announcements (org_id, window_id, page_id, title, message, notify, created_by)
       VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id"#,
    access.org_id,
    input.window_id,
    page,
    title,
    text,
    input.notify,
    access.actor.user_id(),
  )
  .fetch_one(&mut *tx)
  .await?;
  set_components(&mut tx, id, page, &input.component_ids).await?;
  advance(&mut tx, id).await?;
  audit::record(
    &mut *tx,
    &access,
    "maintenance.announced",
    id,
    json!({ "pageId": page, "windowId": input.window_id }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  let announcement = announcements(&state, page, Some(id))
    .await?
    .pop()
    .ok_or(ApiError::NotFound("announcement"))?;
  Ok((StatusCode::CREATED, Json(announcement)))
}

/// What to change; each one left out stays as it is.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementUpdate {
  pub title: Option<String>,
  /// The first update of occurrences announced from now on.
  pub message: Option<String>,
  pub component_ids: Option<Vec<Uuid>>,
  pub notify: Option<bool>,
}

/// Update an announcement.
///
/// Changes what later steps say and take down; the report told now takes
/// a new title at once.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/status-pages/{id}/announcements/{announcement}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("announcement" = Uuid, Path)),
  request_body = AnnouncementUpdate, responses((status = 200, body = Announcement)))]
async fn update_announcement(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
  Json(input): Json<AnnouncementUpdate>,
) -> ApiResult<Json<Announcement>> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let title = input
    .title
    .as_deref()
    .map(|title| required("title", title, 200))
    .transpose()?;
  let text = input.message.as_deref().map(message).transpose()?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  sqlx::query_scalar!(
    r#"UPDATE maintenance_announcements SET title = coalesce($3, title), message = coalesce($4, message),
              notify = coalesce($5, notify)
       WHERE id = $1 AND page_id = $2 RETURNING id"#,
    id,
    page,
    title,
    text,
    input.notify,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("announcement"))?;
  if let Some(title) = &title {
    sqlx::query!(
      "UPDATE status_reports SET title = $2, updated_at = now() WHERE announcement_id = $1 AND resolved_at IS NULL",
      id,
      title,
    )
    .execute(&mut *tx)
    .await?;
  }
  if let Some(components) = &input.component_ids {
    set_components(&mut tx, id, page, components).await?;
  }
  audit::record(&mut *tx, &access, "maintenance.announcement_updated", id, json!({})).await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(
    announcements(&state, page, Some(id))
      .await?
      .pop()
      .ok_or(ApiError::NotFound("announcement"))?,
  ))
}

/// Stop announcing a window.
///
/// Stops announcing the window; the occurrence told now is cancelled.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/status-pages/{id}/announcements/{announcement}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("announcement" = Uuid, Path)),
  responses((status = 204)))]
async fn stop_announcing(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  let notify = sqlx::query_scalar!(
    "SELECT notify FROM maintenance_announcements WHERE id = $1 AND page_id = $2 FOR UPDATE",
    id,
    page
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("announcement"))?;
  cancel(&mut tx, id, notify).await?;
  sqlx::query!("DELETE FROM maintenance_announcements WHERE id = $1", id)
    .execute(&mut *tx)
    .await?;
  audit::record(&mut *tx, &access, "maintenance.announcement_removed", id, json!({})).await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Completes the occurrence an announcement tells now, as cancelled.
async fn cancel(tx: &mut Transaction<'_, Postgres>, announcement: Uuid, notify: bool) -> sqlx::Result<()> {
  let open = sqlx::query_scalar!(
    "SELECT id FROM status_reports WHERE announcement_id = $1 AND resolved_at IS NULL",
    announcement
  )
  .fetch_all(&mut **tx)
  .await?;
  for report in open {
    add_update(tx, report, &step(ReportState::Completed, CANCELLED, None, notify)).await?;
  }
  Ok(())
}

fn step<'a>(state: ReportState, message: &'a str, impacts: Option<&'a [ImpactInput]>, notify: bool) -> Update<'a> {
  Update {
    state,
    message,
    impacts,
    notify,
    author: None,
    by_person: false,
  }
}

/// An announcement's occurrence now, as `advance` reads it.
struct Occurrence {
  page: Uuid,
  title: String,
  message: String,
  notify: bool,
  starts: DateTime<Utc>,
  ends: DateTime<Utc>,
  now: DateTime<Utc>,
  /// What it takes down while it runs.
  planned: Vec<ImpactInput>,
}

/// Brings the announcement's report in line with its window now: opens the
/// next occurrence as scheduled, starts it, completes it, or follows the
/// window to new times. A report a person closed early stays closed.
/// Answers the page, when anything changed.
async fn advance(tx: &mut Transaction<'_, Postgres>, announcement: Uuid) -> sqlx::Result<Option<(Uuid, Uuid)>> {
  let Some(row) = sqlx::query!(
    r#"SELECT a.org_id, a.page_id, a.title, a.message, a.notify, a.window_id,
              o.starts_at AS "starts_at?", o.ends_at AS "ends_at?", now() AS "now!"
       FROM maintenance_announcements a
       LEFT JOIN maintenance_windows w ON w.id = a.window_id
       LEFT JOIN LATERAL maintenance_occurrence(w, now()) o ON w.id IS NOT NULL
       WHERE a.id = $1"#,
    announcement
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(None);
  };
  let page = (row.org_id, row.page_id);
  let (Some(_), Some(starts), Some(ends)) = (row.window_id, row.starts_at, row.ends_at) else {
    cancel(tx, announcement, row.notify).await?;
    sqlx::query!("DELETE FROM maintenance_announcements WHERE id = $1", announcement)
      .execute(&mut **tx)
      .await?;
    return Ok(Some(page));
  };
  let planned = sqlx::query_scalar!(
    "SELECT component_id FROM maintenance_announcement_components WHERE announcement_id = $1",
    announcement
  )
  .fetch_all(&mut **tx)
  .await?
  .into_iter()
  .map(|component_id| ImpactInput {
    component_id,
    impact: ComponentImpact::Maintenance,
  })
  .collect();
  let occurrence = Occurrence {
    page: row.page_id,
    title: row.title,
    message: row.message,
    notify: row.notify,
    starts,
    ends,
    now: row.now,
    planned,
  };
  let open = sqlx::query!(
    r#"SELECT id, state, starts_at AS "starts_at!", ends_at AS "ends_at!" FROM status_reports
       WHERE announcement_id = $1 AND resolved_at IS NULL"#,
    announcement
  )
  .fetch_optional(&mut **tx)
  .await?;
  let moved = match open {
    None => schedule(tx, announcement, occurrence).await?,
    Some(open) => follow(tx, open.id, &open.state, (open.starts_at, open.ends_at), &occurrence).await?,
  };
  Ok(moved.then_some(page))
}

/// Opens the report telling the occurrence, unless it was told already or
/// is over.
async fn schedule(tx: &mut Transaction<'_, Postgres>, announcement: Uuid, now: Occurrence) -> sqlx::Result<bool> {
  let told = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM status_reports WHERE announcement_id = $1 AND starts_at = $2) AS "e!""#,
    announcement,
    now.starts,
  )
  .fetch_one(&mut **tx)
  .await?;
  if told || now.ends <= now.now {
    return Ok(false);
  }
  let started = now.starts <= now.now;
  let report = open_report(
    tx,
    now.page,
    &NewReport {
      kind: ReportKind::Maintenance,
      title: now.title,
      state: if started {
        ReportState::InProgress
      } else {
        ReportState::Scheduled
      },
      message: now.message,
      impacts: if started { now.planned } else { Vec::new() },
      incidents: Vec::new(),
      notify: now.notify,
      draft: false,
      automatic: true,
      author: None,
      starts_at: Some(now.starts),
      ends_at: Some(now.ends),
    },
  )
  .await?;
  sqlx::query!(
    "UPDATE status_reports SET announcement_id = $2 WHERE id = $1",
    report,
    announcement
  )
  .execute(&mut **tx)
  .await?;
  Ok(true)
}

/// Moves the open report along: to the window's new times, then started,
/// then completed, as the clock has reached them.
async fn follow(
  tx: &mut Transaction<'_, Postgres>,
  report: Uuid,
  state: &str,
  told: (DateTime<Utc>, DateTime<Utc>),
  now: &Occurrence,
) -> sqlx::Result<bool> {
  let mut moved = false;
  let (mut starts, mut ends) = told;
  // The window moved: a scheduled occurrence follows it to its new times.
  // One under way keeps its start and takes the end of the occurrence going
  // on now; when none is, because the window moved later, it stops now.
  if state == "scheduled" && told != (now.starts, now.ends) && now.ends > now.now {
    (starts, ends) = (now.starts, now.ends);
  } else if state == "in_progress" {
    ends = if now.starts <= now.now {
      now.ends
    } else {
      ends.min(now.now)
    };
  }
  if (starts, ends) != told {
    sqlx::query!(
      "UPDATE status_reports SET starts_at = $2, ends_at = $3, updated_at = now() WHERE id = $1",
      report,
      starts,
      ends,
    )
    .execute(&mut **tx)
    .await?;
    if state == "scheduled" {
      let message = format!("Rescheduled. {}", now.message);
      add_update(tx, report, &step(ReportState::Scheduled, &message, None, now.notify)).await?;
    }
    moved = true;
  }
  let mut running = state == "in_progress";
  if state == "scheduled" && starts <= now.now {
    let impacts = Some(now.planned.as_slice());
    add_update(tx, report, &step(ReportState::InProgress, STARTED, impacts, now.notify)).await?;
    running = true;
    moved = true;
  }
  if running && ends <= now.now {
    add_update(tx, report, &step(ReportState::Completed, COMPLETED, None, now.notify)).await?;
    moved = true;
  }
  Ok(moved)
}

/// Moves every announced maintenance along, each claimed so that one
/// replica moves it.
pub async fn run_announcements(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(30));
  loop {
    tick.tick().await;
    if let Err(error) = advance_all(&state).await {
      tracing::error!(%error, "announcing maintenance failed");
    }
  }
}

pub async fn advance_all(state: &AppState) -> sqlx::Result<()> {
  let ids = sqlx::query_scalar!("SELECT id FROM maintenance_announcements ORDER BY id")
    .fetch_all(&state.db)
    .await?;
  for id in ids {
    let mut tx = state.db.begin().await?;
    let claimed = sqlx::query_scalar!(
      "SELECT id FROM maintenance_announcements WHERE id = $1 FOR UPDATE SKIP LOCKED",
      id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if claimed.is_none() {
      continue;
    }
    if let Some((org, page)) = advance(&mut tx, id).await? {
      changed(&mut tx, org, page).await?;
    }
    tx.commit().await?;
  }
  Ok(())
}
