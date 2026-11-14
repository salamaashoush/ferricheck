//! Status reports: what a page tells its readers about one outage or one
//! maintenance, as a stream of updates, naming the components it affects
//! and linked to the incidents behind it.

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
use crate::api::types::{Cursor, Page, required};
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;

use super::changed;
use super::pages::{lock, visible};
use crate::events::EventKind;
use crate::extract::{Json, Path, Query};

#[must_use]
pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_reports, create_report))
    .routes(routes!(get_report, update_report, delete_report))
    .routes(routes!(post_update))
    .routes(routes!(edit_update))
    .routes(routes!(publish_report))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
  Incident,
  Maintenance,
}

impl ReportKind {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Incident => "incident",
      Self::Maintenance => "maintenance",
    }
  }
}

/// An incident report goes investigating, identified, monitoring,
/// resolved; a maintenance report scheduled, in progress, completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportState {
  Investigating,
  Identified,
  Monitoring,
  Resolved,
  Scheduled,
  InProgress,
  Completed,
}

impl ReportState {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Investigating => "investigating",
      Self::Identified => "identified",
      Self::Monitoring => "monitoring",
      Self::Resolved => "resolved",
      Self::Scheduled => "scheduled",
      Self::InProgress => "in_progress",
      Self::Completed => "completed",
    }
  }

  #[must_use]
  pub const fn kind(self) -> ReportKind {
    match self {
      Self::Investigating | Self::Identified | Self::Monitoring | Self::Resolved => ReportKind::Incident,
      Self::Scheduled | Self::InProgress | Self::Completed => ReportKind::Maintenance,
    }
  }

  /// The report is over: its components are free of it.
  #[must_use]
  pub const fn closes(self) -> bool {
    matches!(self, Self::Resolved | Self::Completed)
  }
}

/// What a report says a component suffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComponentImpact {
  Degraded,
  PartialOutage,
  MajorOutage,
  Maintenance,
}

impl ComponentImpact {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Degraded => "degraded",
      Self::PartialOutage => "partial_outage",
      Self::MajorOutage => "major_outage",
      Self::Maintenance => "maintenance",
    }
  }

  /// How much of the time it lasts counts against uptime: a partial outage
  /// a third or so, as Statuspage and Checkly weigh it.
  #[must_use]
  pub const fn downtime(self) -> f64 {
    match self {
      Self::MajorOutage => 1.0,
      Self::PartialOutage => 0.3,
      Self::Degraded | Self::Maintenance => 0.0,
    }
  }

  /// Worse is larger, for the worst of several.
  #[must_use]
  pub const fn rank(self) -> u8 {
    match self {
      Self::Maintenance => 1,
      Self::Degraded => 2,
      Self::PartialOutage => 3,
      Self::MajorOutage => 4,
    }
  }
}

impl std::str::FromStr for ComponentImpact {
  type Err = ApiError;

  fn from_str(text: &str) -> Result<Self, Self::Err> {
    Ok(match text {
      "degraded" => Self::Degraded,
      "partial_outage" => Self::PartialOutage,
      "major_outage" => Self::MajorOutage,
      "maintenance" => Self::Maintenance,
      other => return Err(ApiError::Internal(anyhow::anyhow!("unknown impact {other}"))),
    })
  }
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportComponent {
  pub component_id: Uuid,
  pub name: String,
  pub impact: ComponentImpact,
}

/// An incident a report tells about, in a project the caller reaches.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportIncident {
  pub id: Uuid,
  pub number: i32,
  pub title: String,
  pub status: String,
  pub project_slug: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusReport {
  pub id: Uuid,
  pub page_id: Uuid,
  pub kind: ReportKind,
  pub title: String,
  pub state: ReportState,
  /// Written by automation and waiting for a person to publish it.
  pub draft: bool,
  /// Opened by automation and untouched by a person since, so it resolves
  /// itself when its incidents do.
  pub automatic: bool,
  pub components: Vec<ReportComponent>,
  pub incidents: Vec<ReportIncident>,
  /// Linked incidents in projects the caller does not reach.
  pub hidden_incidents: i64,
  pub updates: i64,
  pub starts_at: Option<DateTime<Utc>>,
  pub ends_at: Option<DateTime<Utc>>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
  pub published_at: Option<DateTime<Utc>>,
  pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportUpdate {
  pub id: Uuid,
  pub state: ReportState,
  pub message: String,
  /// The components and impacts as they stood when it was posted.
  pub impacts: Vec<ReportComponent>,
  pub author: Option<String>,
  /// Whether subscribers were told.
  pub notify: bool,
  pub created_at: DateTime<Utc>,
  pub edited_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusReportDetail {
  #[serde(flatten)]
  pub report: StatusReport,
  pub page_title: String,
  pub page_slug: String,
  /// Newest first.
  pub updates_list: Vec<ReportUpdate>,
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> ApiResult<T> {
  serde_json::from_value(serde_json::Value::String(text.to_owned()))
    .map_err(|error| ApiError::Internal(anyhow::anyhow!("unreadable value {text}: {error}")))
}

/// The page's reports the caller may read, newest first: one by id, or a
/// page of them in a state.
async fn reports(
  state: &AppState,
  access: &OrgAccess,
  page: Uuid,
  id: Option<Uuid>,
  open: Option<bool>,
  cursor: &Cursor,
) -> ApiResult<Vec<StatusReport>> {
  let rows = sqlx::query!(
    r#"SELECT r.id, r.page_id, r.kind, r.title, r.state, r.draft, r.automatic, r.starts_at, r.ends_at,
              r.created_at, r.updated_at, r.published_at, r.resolved_at,
              (SELECT count(*) FROM status_report_updates u WHERE u.report_id = r.id) AS "updates!",
              (SELECT count(*) FROM status_report_incidents ri JOIN incidents i ON i.id = ri.incident_id
               JOIN projects p ON p.id = i.project_id
               WHERE ri.report_id = r.id
                 AND (p.deleted_at IS NOT NULL OR NOT ($6::uuid[] IS NULL OR i.project_id = ANY($6)))) AS "hidden!"
       FROM status_reports r
       WHERE r.page_id = $1 AND ($2::uuid IS NULL OR r.id = $2) AND r.id < $3
         AND ($4::bool IS NULL OR (r.resolved_at IS NULL) = $4)
       ORDER BY r.id DESC LIMIT $5"#,
    page,
    id,
    cursor.before(),
    open,
    cursor.limit() + 1,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
  let components = sqlx::query!(
    r#"SELECT rc.report_id, rc.component_id, sc.name, rc.impact
       FROM status_report_components rc JOIN status_components sc ON sc.id = rc.component_id
       WHERE rc.report_id = ANY($1) ORDER BY sc.position"#,
    &ids,
  )
  .fetch_all(&state.db)
  .await?;
  let incidents = sqlx::query!(
    r#"SELECT ri.report_id, i.id, i.number, i.title, i.status, p.slug AS project_slug
       FROM status_report_incidents ri JOIN incidents i ON i.id = ri.incident_id
       JOIN projects p ON p.id = i.project_id
       WHERE ri.report_id = ANY($1) AND p.deleted_at IS NULL AND ($2::uuid[] IS NULL OR i.project_id = ANY($2))
       ORDER BY i.number"#,
    &ids,
    access.reachable(),
  )
  .fetch_all(&state.db)
  .await?;
  let mut out = Vec::with_capacity(rows.len());
  for row in rows {
    out.push(StatusReport {
      components: components
        .iter()
        .filter(|c| c.report_id == row.id)
        .map(|c| {
          Ok(ReportComponent {
            component_id: c.component_id,
            name: c.name.clone(),
            impact: c.impact.parse()?,
          })
        })
        .collect::<ApiResult<_>>()?,
      incidents: incidents
        .iter()
        .filter(|i| i.report_id == row.id)
        .map(|i| ReportIncident {
          id: i.id,
          number: i.number,
          title: i.title.clone(),
          status: i.status.clone(),
          project_slug: i.project_slug.clone(),
        })
        .collect(),
      id: row.id,
      page_id: row.page_id,
      kind: parse(&row.kind)?,
      title: row.title,
      state: parse(&row.state)?,
      draft: row.draft,
      automatic: row.automatic,
      hidden_incidents: row.hidden,
      updates: row.updates,
      starts_at: row.starts_at,
      ends_at: row.ends_at,
      created_at: row.created_at,
      updated_at: row.updated_at,
      published_at: row.published_at,
      resolved_at: row.resolved_at,
    });
  }
  Ok(out)
}

pub(crate) async fn detail(
  state: &AppState,
  access: &OrgAccess,
  page: Uuid,
  id: Uuid,
) -> ApiResult<StatusReportDetail> {
  let report = reports(state, access, page, Some(id), None, &Cursor::default())
    .await?
    .pop()
    .ok_or(ApiError::NotFound("status report"))?;
  let page_row = sqlx::query!("SELECT title, slug FROM status_pages WHERE id = $1", page)
    .fetch_one(&state.db)
    .await?;
  let rows = sqlx::query!(
    r#"SELECT u.id, u.state, u.message, u.impacts, u.notify, u.created_at, u.edited_at, a.name AS "author?"
       FROM status_report_updates u LEFT JOIN users a ON a.id = u.author_id
       WHERE u.report_id = $1 ORDER BY u.id DESC"#,
    id,
  )
  .fetch_all(&state.db)
  .await?;
  let updates_list = rows
    .into_iter()
    .map(|row| {
      Ok(ReportUpdate {
        id: row.id,
        state: parse(&row.state)?,
        message: row.message,
        impacts: serde_json::from_value(row.impacts).unwrap_or_default(),
        author: row.author,
        notify: row.notify,
        created_at: row.created_at,
        edited_at: row.edited_at,
      })
    })
    .collect::<ApiResult<_>>()?;
  Ok(StatusReportDetail {
    report,
    page_title: page_row.title,
    page_slug: page_row.slug,
    updates_list,
  })
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ReportFilter {
  /// Only open reports, or only closed ones; both when omitted.
  pub open: Option<bool>,
}

/// List a page's reports.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/reports", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), Cursor, ReportFilter),
  responses((status = 200, body = Page<StatusReport>)))]
async fn list_reports(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Query(cursor): Query<Cursor>,
  Query(filter): Query<ReportFilter>,
) -> ApiResult<Json<Page<StatusReport>>> {
  let (_, page) = path;
  visible(&state, &access, page).await?;
  let rows = reports(&state, &access, page, None, filter.open, &cursor).await?;
  Ok(Json(Page::from_overfetch(rows, cursor.limit(), |row| row.id)))
}

#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImpactInput {
  pub component_id: Uuid,
  pub impact: ComponentImpact,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportInput {
  pub title: String,
  /// An incident report's first state; maintenance is announced from its
  /// window.
  pub state: ReportState,
  /// The first update, as readers see it.
  pub message: String,
  #[serde(default)]
  pub components: Vec<ImpactInput>,
  /// The incidents it tells about.
  #[serde(default)]
  pub incident_ids: Vec<Uuid>,
  /// Tell the page's subscribers; true unless false.
  #[serde(default = "yes")]
  pub notify: bool,
  /// Save it unpublished, for someone to publish later.
  #[serde(default)]
  pub draft: bool,
}

const fn yes() -> bool {
  true
}

/// What opening a report writes, by a person or by automation.
pub(crate) struct NewReport {
  pub kind: ReportKind,
  pub title: String,
  pub state: ReportState,
  pub message: String,
  pub impacts: Vec<ImpactInput>,
  pub incidents: Vec<Uuid>,
  pub notify: bool,
  pub draft: bool,
  pub automatic: bool,
  pub author: Option<Uuid>,
  pub starts_at: Option<DateTime<Utc>>,
  pub ends_at: Option<DateTime<Utc>>,
}

fn message(text: &str) -> ApiResult<String> {
  let text = text.trim();
  if text.is_empty() {
    return Err(ApiError::invalid("message", "say what your users should know"));
  }
  if text.chars().count() > 5000 {
    return Err(ApiError::invalid("message", "at most 5000 characters"));
  }
  Ok(text.to_owned())
}

/// Checks that `impacts` name distinct components of `page`.
async fn page_components(tx: &mut Transaction<'_, Postgres>, page: Uuid, impacts: &[ImpactInput]) -> ApiResult<()> {
  let mut ids: Vec<Uuid> = impacts.iter().map(|impact| impact.component_id).collect();
  ids.sort_unstable();
  ids.dedup();
  if ids.len() != impacts.len() {
    return Err(ApiError::invalid("components", "name each component once"));
  }
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM status_components WHERE page_id = $1 AND id = ANY($2)"#,
    page,
    &ids,
  )
  .fetch_one(&mut **tx)
  .await?;
  if usize::try_from(found).unwrap_or(0) != ids.len() {
    return Err(ApiError::invalid(
      "components",
      "one of the components is not on this page",
    ));
  }
  Ok(())
}

/// Checks the caller reaches every incident in `ids`, of its organization.
async fn reachable_incidents(tx: &mut Transaction<'_, Postgres>, access: &OrgAccess, ids: &[Uuid]) -> ApiResult<()> {
  let mut distinct = ids.to_vec();
  distinct.sort_unstable();
  distinct.dedup();
  let found = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM incidents i JOIN projects p ON p.id = i.project_id
       WHERE i.org_id = $1 AND i.id = ANY($2) AND p.deleted_at IS NULL
         AND ($3::uuid[] IS NULL OR i.project_id = ANY($3))"#,
    access.org_id,
    &distinct,
    access.reachable(),
  )
  .fetch_one(&mut **tx)
  .await?;
  if usize::try_from(found).unwrap_or(0) != distinct.len() {
    return Err(ApiError::invalid("incidentIds", "one of the incidents does not exist"));
  }
  Ok(())
}

/// The components `impacts` names, with their names, for an update's record.
async fn named(tx: &mut Transaction<'_, Postgres>, impacts: &[ImpactInput]) -> sqlx::Result<Vec<ReportComponent>> {
  let ids: Vec<Uuid> = impacts.iter().map(|impact| impact.component_id).collect();
  let names = sqlx::query!(
    "SELECT id, name FROM status_components WHERE id = ANY($1) ORDER BY position",
    &ids
  )
  .fetch_all(&mut **tx)
  .await?;
  Ok(
    names
      .into_iter()
      .filter_map(|row| {
        impacts
          .iter()
          .find(|impact| impact.component_id == row.id)
          .map(|impact| ReportComponent {
            component_id: row.id,
            name: row.name,
            impact: impact.impact,
          })
      })
      .collect(),
  )
}

/// Opens a report on `page`, with its first update, linked to `incidents`.
pub(crate) async fn open_report(tx: &mut Transaction<'_, Postgres>, page: Uuid, new: &NewReport) -> sqlx::Result<Uuid> {
  let id = sqlx::query_scalar!(
    r#"INSERT INTO status_reports (page_id, kind, title, state, draft, automatic, starts_at, ends_at, created_by,
                                   published_at, resolved_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, CASE WHEN $5 THEN NULL ELSE now() END,
               CASE WHEN $10 THEN now() END)
       RETURNING id"#,
    page,
    new.kind.as_str(),
    new.title,
    new.state.as_str(),
    new.draft,
    new.automatic,
    new.starts_at,
    new.ends_at,
    new.author,
    new.state.closes(),
  )
  .fetch_one(&mut **tx)
  .await?;
  link(tx, id, &new.incidents).await?;
  set_impacts(tx, id, &new.impacts, new.state).await?;
  record_update(tx, id, new.state, &new.message, new.notify && !new.draft, new.author).await?;
  if !new.draft {
    sync_phases(tx, id).await?;
  }
  Ok(id)
}

/// Links `incidents` to the report and tells each incident's page.
pub(crate) async fn link(tx: &mut Transaction<'_, Postgres>, report: Uuid, incidents: &[Uuid]) -> sqlx::Result<()> {
  let added = sqlx::query!(
    r#"WITH added AS (
         INSERT INTO status_report_incidents (report_id, incident_id) SELECT $1, unnest($2::uuid[])
         ON CONFLICT DO NOTHING RETURNING incident_id
       )
       SELECT i.id, i.org_id, i.project_id FROM added JOIN incidents i ON i.id = added.incident_id"#,
    report,
    incidents,
  )
  .fetch_all(&mut **tx)
  .await?;
  for incident in added {
    publish(
      &mut **tx,
      incident.org_id,
      Some(incident.project_id),
      EventKind::IncidentUpdated,
      json!({ "incidentId": incident.id }),
    )
    .await?;
  }
  Ok(())
}

/// Replaces what the report says its components suffer; a closing state
/// frees every component.
async fn set_impacts(
  tx: &mut Transaction<'_, Postgres>,
  report: Uuid,
  impacts: &[ImpactInput],
  state: ReportState,
) -> sqlx::Result<()> {
  sqlx::query!("DELETE FROM status_report_components WHERE report_id = $1", report)
    .execute(&mut **tx)
    .await?;
  if state.closes() {
    return Ok(());
  }
  for impact in impacts {
    sqlx::query!(
      "INSERT INTO status_report_components (report_id, component_id, impact) VALUES ($1, $2, $3)",
      report,
      impact.component_id,
      impact.impact.as_str(),
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

/// Adds an update with the report's components as they stand now.
async fn record_update(
  tx: &mut Transaction<'_, Postgres>,
  report: Uuid,
  state: ReportState,
  message: &str,
  notify: bool,
  author: Option<Uuid>,
) -> sqlx::Result<Uuid> {
  let current = sqlx::query!(
    "SELECT component_id, impact FROM status_report_components WHERE report_id = $1",
    report
  )
  .fetch_all(&mut **tx)
  .await?
  .into_iter()
  .filter_map(|row| {
    row.impact.parse().ok().map(|impact| ImpactInput {
      component_id: row.component_id,
      impact,
    })
  })
  .collect::<Vec<_>>();
  let impacts = serde_json::to_value(named(tx, &current).await?).unwrap_or_default();
  let id = sqlx::query_scalar!(
    r#"INSERT INTO status_report_updates (report_id, state, message, impacts, author_id, notify)
       VALUES ($1, $2, $3, $4, $5, $6) RETURNING id"#,
    report,
    state.as_str(),
    message,
    impacts,
    author,
    notify,
  )
  .fetch_one(&mut **tx)
  .await?;
  if notify {
    super::subscribers::enqueue_update(tx, id).await?;
  }
  Ok(id)
}

/// Brings the components' phases in line with what the published report
/// says now: a phase ends when its component leaves the report or changes
/// impact, and one starts for each new impact.
async fn sync_phases(tx: &mut Transaction<'_, Postgres>, report: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    r#"UPDATE status_component_phases ph SET ended_at = now()
       WHERE ph.report_id = $1 AND ph.ended_at IS NULL AND NOT EXISTS (
         SELECT 1 FROM status_report_components rc
         WHERE rc.report_id = $1 AND rc.component_id = ph.component_id AND rc.impact = ph.impact)"#,
    report,
  )
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    r#"INSERT INTO status_component_phases (component_id, report_id, impact, started_at)
       SELECT rc.component_id, rc.report_id, rc.impact, now() FROM status_report_components rc
       WHERE rc.report_id = $1 AND NOT EXISTS (
         SELECT 1 FROM status_component_phases ph
         WHERE ph.report_id = $1 AND ph.component_id = rc.component_id AND ph.ended_at IS NULL)"#,
    report,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// An update to post: the new state and message, the components' impacts
/// when they change, and who posts it.
pub(crate) struct Update<'a> {
  pub state: ReportState,
  pub message: &'a str,
  pub impacts: Option<&'a [ImpactInput]>,
  pub notify: bool,
  pub author: Option<Uuid>,
  /// A person posting takes the report out of automation.
  pub by_person: bool,
}

/// Posts an update, closing the report when its state does.
pub(crate) async fn add_update(
  tx: &mut Transaction<'_, Postgres>,
  report: Uuid,
  update: &Update<'_>,
) -> sqlx::Result<Uuid> {
  let Update {
    state,
    message,
    impacts,
    notify,
    author,
    by_person,
  } = *update;
  let row = sqlx::query!(
    r#"UPDATE status_reports SET state = $2, updated_at = now(),
              resolved_at = CASE WHEN $3 THEN coalesce(resolved_at, now()) END,
              automatic = automatic AND NOT $4
       WHERE id = $1 RETURNING draft"#,
    report,
    state.as_str(),
    state.closes(),
    by_person,
  )
  .fetch_one(&mut **tx)
  .await?;
  match impacts {
    Some(impacts) => set_impacts(tx, report, impacts, state).await?,
    None if state.closes() => set_impacts(tx, report, &[], state).await?,
    None => {},
  }
  let id = record_update(tx, report, state, message, notify && !row.draft, author).await?;
  if !row.draft {
    sync_phases(tx, report).await?;
  }
  Ok(id)
}

/// Publishes a draft: readers and subscribers see it from now on.
pub(crate) async fn publish_draft(tx: &mut Transaction<'_, Postgres>, report: Uuid) -> sqlx::Result<bool> {
  let published = sqlx::query!(
    "UPDATE status_reports SET draft = false, published_at = now(), updated_at = now() WHERE id = $1 AND draft",
    report
  )
  .execute(&mut **tx)
  .await?
  .rows_affected()
    > 0;
  if published {
    sync_phases(tx, report).await?;
  }
  Ok(published)
}

/// Tells each incident the report covers that an update was posted to the
/// page, on its timeline.
async fn tell_incidents(tx: &mut Transaction<'_, Postgres>, report: Uuid, author: Option<Uuid>) -> sqlx::Result<()> {
  let incidents = sqlx::query!(
    r#"SELECT i.id, i.org_id, i.project_id, p.title AS page
       FROM status_report_incidents ri JOIN incidents i ON i.id = ri.incident_id
       JOIN status_reports r ON r.id = ri.report_id JOIN status_pages p ON p.id = r.page_id
       WHERE ri.report_id = $1"#,
    report,
  )
  .fetch_all(&mut **tx)
  .await?;
  for incident in incidents {
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body, author_id) VALUES ($1, 'status_update', $2, $3)",
      incident.id,
      incident.page,
      author,
    )
    .execute(&mut **tx)
    .await?;
    publish(
      &mut **tx,
      incident.org_id,
      Some(incident.project_id),
      EventKind::IncidentUpdated,
      json!({ "incidentId": incident.id }),
    )
    .await?;
  }
  Ok(())
}

/// Open a status report.
///
/// Opens a report on the page. From an incident, pass its id: the report
/// links it and its timeline says so.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/reports", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = ReportInput,
  responses((status = 201, body = StatusReportDetail)))]
async fn create_report(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(input): Json<ReportInput>,
) -> ApiResult<(StatusCode, Json<StatusReportDetail>)> {
  let (_, page) = path;
  access.require(OrgAction::StatusReportsPost)?;
  if input.state.kind() != ReportKind::Incident {
    return Err(ApiError::invalid(
      "state",
      "announce maintenance from its maintenance window",
    ));
  }
  let title = required("title", &input.title, 200)?;
  let text = message(&input.message)?;
  let mut tx = state.db.begin().await?;
  lock(&mut tx, access.org_id, page).await?;
  page_components(&mut tx, page, &input.components).await?;
  reachable_incidents(&mut tx, &access, &input.incident_ids).await?;
  let new = NewReport {
    kind: ReportKind::Incident,
    title,
    state: input.state,
    message: text,
    impacts: input.components,
    incidents: input.incident_ids,
    notify: input.notify,
    draft: input.draft,
    automatic: false,
    author: access.actor.user_id(),
    starts_at: None,
    ends_at: None,
  };
  let id = open_report(&mut tx, page, &new).await?;
  if !new.draft {
    tell_incidents(&mut tx, id, new.author).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "status_report.created",
    id,
    json!({ "pageId": page, "title": new.title, "state": new.state, "draft": new.draft, "incidents": new.incidents }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(detail(&state, &access, page, id).await?)))
}

/// Get a status report.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("report" = Uuid, Path)),
  responses((status = 200, body = StatusReportDetail)))]
async fn get_report(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<Json<StatusReportDetail>> {
  let (_, page, id) = path;
  visible(&state, &access, page).await?;
  Ok(Json(detail(&state, &access, page, id).await?))
}

/// One of the page's reports, locked for a change; its kind and whether it
/// is a draft.
async fn owned(
  tx: &mut Transaction<'_, Postgres>,
  access: &OrgAccess,
  page: Uuid,
  id: Uuid,
) -> ApiResult<(ReportKind, bool)> {
  lock(tx, access.org_id, page).await?;
  let row = sqlx::query!(
    "SELECT kind, draft FROM status_reports WHERE id = $1 AND page_id = $2 FOR UPDATE",
    id,
    page
  )
  .fetch_optional(&mut **tx)
  .await?
  .ok_or(ApiError::NotFound("status report"))?;
  Ok((parse(&row.kind)?, row.draft))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportChange {
  pub title: Option<String>,
  /// The incidents it tells about. Incidents in projects the caller does
  /// not reach stay.
  pub incident_ids: Option<Vec<Uuid>>,
}

/// Update a status report.
///
/// Renames the report or changes the incidents it is linked to.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("report" = Uuid, Path)), request_body = ReportChange,
  responses((status = 200, body = StatusReportDetail)))]
async fn update_report(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
  Json(change): Json<ReportChange>,
) -> ApiResult<Json<StatusReportDetail>> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let title = change
    .title
    .as_deref()
    .map(|title| required("title", title, 200))
    .transpose()?;
  let mut tx = state.db.begin().await?;
  owned(&mut tx, &access, page, id).await?;
  sqlx::query!(
    "UPDATE status_reports SET title = coalesce($2, title), automatic = false, updated_at = now() WHERE id = $1",
    id,
    title,
  )
  .execute(&mut *tx)
  .await?;
  if let Some(incidents) = &change.incident_ids {
    reachable_incidents(&mut tx, &access, incidents).await?;
    let dropped = sqlx::query!(
      r#"DELETE FROM status_report_incidents ri USING incidents i, projects p
         WHERE ri.report_id = $1 AND i.id = ri.incident_id AND p.id = i.project_id AND p.deleted_at IS NULL
           AND ($2::uuid[] IS NULL OR i.project_id = ANY($2)) AND NOT (ri.incident_id = ANY($3))
         RETURNING i.id, i.org_id, i.project_id"#,
      id,
      access.reachable(),
      incidents,
    )
    .fetch_all(&mut *tx)
    .await?;
    for incident in dropped {
      publish(
        &mut *tx,
        incident.org_id,
        Some(incident.project_id),
        EventKind::IncidentUpdated,
        json!({ "incidentId": incident.id }),
      )
      .await?;
    }
    link(&mut tx, id, incidents).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "status_report.updated",
    id,
    json!({ "pageId": page, "title": title, "incidents": change.incident_ids }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(detail(&state, &access, page, id).await?))
}

/// Delete a status report.
///
/// Deletes a report, for one posted by mistake: it leaves the page and the
/// uptime it cost goes with it. Subscribers who were told are not told
/// again.
#[utoipa::path(delete, path = "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("report" = Uuid, Path)), responses((status = 204)))]
async fn delete_report(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let mut tx = state.db.begin().await?;
  owned(&mut tx, &access, page, id).await?;
  let title = sqlx::query_scalar!("DELETE FROM status_reports WHERE id = $1 RETURNING title", id)
    .fetch_one(&mut *tx)
    .await?;
  audit::record(
    &mut *tx,
    &access,
    "status_report.deleted",
    id,
    json!({ "pageId": page, "title": title }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInput {
  pub state: ReportState,
  pub message: String,
  /// The components it affects now; left out, they stay as they are. A
  /// closing state frees them all.
  pub components: Option<Vec<ImpactInput>>,
  /// Tell the page's subscribers; true unless false.
  #[serde(default = "yes")]
  pub notify: bool,
}

/// Post a status update.
///
/// Posts an update to the report: its new state, what readers should know,
/// and what each component suffers now.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/updates", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("report" = Uuid, Path)), request_body = UpdateInput,
  responses((status = 201, body = StatusReportDetail)))]
async fn post_update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
  Json(input): Json<UpdateInput>,
) -> ApiResult<(StatusCode, Json<StatusReportDetail>)> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let text = message(&input.message)?;
  let mut tx = state.db.begin().await?;
  let (kind, draft) = owned(&mut tx, &access, page, id).await?;
  if input.state.kind() != kind {
    return Err(ApiError::invalid(
      "state",
      format!(
        "a {} report cannot be {}",
        kind.as_str(),
        input.state.as_str().replace('_', " ")
      ),
    ));
  }
  if let Some(components) = &input.components {
    page_components(&mut tx, page, components).await?;
  }
  add_update(
    &mut tx,
    id,
    &Update {
      state: input.state,
      message: &text,
      impacts: input.components.as_deref(),
      notify: input.notify,
      author: access.actor.user_id(),
      by_person: true,
    },
  )
  .await?;
  if !draft {
    tell_incidents(&mut tx, id, access.actor.user_id()).await?;
  }
  audit::record(
    &mut *tx,
    &access,
    "status_report.update_posted",
    id,
    json!({ "pageId": page, "state": input.state, "notify": input.notify }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(detail(&state, &access, page, id).await?)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct UpdateEdit {
  pub message: String,
}

/// Correct a status update.
///
/// Corrects an update's text. Subscribers who were told are not told
/// again; the update says it was edited.
#[utoipa::path(patch, path = "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/updates/{update}", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("report" = Uuid, Path), ("update" = Uuid, Path)),
  request_body = UpdateEdit, responses((status = 200, body = StatusReportDetail)))]
async fn edit_update(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid, Uuid)>,
  Json(input): Json<UpdateEdit>,
) -> ApiResult<Json<StatusReportDetail>> {
  let (_, page, id, update) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let text = message(&input.message)?;
  let mut tx = state.db.begin().await?;
  owned(&mut tx, &access, page, id).await?;
  sqlx::query!(
    "UPDATE status_report_updates SET message = $3, edited_at = now() WHERE id = $1 AND report_id = $2 RETURNING id",
    update,
    id,
    text,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("update"))?;
  sqlx::query!(
    "UPDATE status_reports SET automatic = false, updated_at = now() WHERE id = $1",
    id
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "status_report.update_edited",
    update,
    json!({ "pageId": page, "reportId": id }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(detail(&state, &access, page, id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PublishInput {
  /// Tell the page's subscribers; true unless false.
  #[serde(default = "yes")]
  pub notify: bool,
}

/// Publish a draft report.
///
/// Publishes a draft automation wrote: the page shows it, and its
/// components' impacts count from now.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/publish", tag = "status-pages",
  params(("org" = String, Path), ("id" = Uuid, Path), ("report" = Uuid, Path)), request_body = PublishInput,
  responses((status = 200, body = StatusReportDetail)))]
async fn publish_report(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, Uuid)>,
  Json(input): Json<PublishInput>,
) -> ApiResult<Json<StatusReportDetail>> {
  let (_, page, id) = path;
  access.require(OrgAction::StatusReportsPost)?;
  let mut tx = state.db.begin().await?;
  owned(&mut tx, &access, page, id).await?;
  if !publish_draft(&mut tx, id).await? {
    return Err(ApiError::Conflict("the report is already published".to_owned()));
  }
  let latest = sqlx::query_scalar!(
    r#"UPDATE status_report_updates SET notify = $2
       WHERE id = (SELECT id FROM status_report_updates WHERE report_id = $1 ORDER BY id DESC LIMIT 1)
       RETURNING id"#,
    id,
    input.notify,
  )
  .fetch_one(&mut *tx)
  .await?;
  if input.notify {
    super::subscribers::enqueue_update(&mut tx, latest).await?;
  }
  tell_incidents(&mut tx, id, access.actor.user_id()).await?;
  audit::record(
    &mut *tx,
    &access,
    "status_report.published",
    id,
    json!({ "pageId": page, "notify": input.notify }),
  )
  .await?;
  changed(&mut tx, access.org_id, page).await?;
  tx.commit().await?;
  Ok(Json(detail(&state, &access, page, id).await?))
}

/// The reports an incident is told in, on pages the caller sees.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IncidentReport {
  pub page_id: Uuid,
  pub page_title: String,
  pub report_id: Uuid,
  pub title: String,
  pub state: ReportState,
  pub draft: bool,
  pub updated_at: DateTime<Utc>,
}

pub(crate) async fn of_incident(state: &AppState, incident: Uuid) -> ApiResult<Vec<IncidentReport>> {
  sqlx::query!(
    r#"SELECT p.id AS page_id, p.title AS page_title, r.id, r.title, r.state, r.draft, r.updated_at
       FROM status_report_incidents ri JOIN status_reports r ON r.id = ri.report_id
       JOIN status_pages p ON p.id = r.page_id
       WHERE ri.incident_id = $1 ORDER BY r.id"#,
    incident,
  )
  .fetch_all(&state.db)
  .await?
  .into_iter()
  .map(|row| {
    Ok(IncidentReport {
      page_id: row.page_id,
      page_title: row.page_title,
      report_id: row.id,
      title: row.title,
      state: parse(&row.state)?,
      draft: row.draft,
      updated_at: row.updated_at,
    })
  })
  .collect()
}
