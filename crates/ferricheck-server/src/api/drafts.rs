//! Checks written by the model. A draft explores its start page on a runner,
//! has the model write a script from what is there, tries the script on the
//! runner, and feeds any failure back for a rewrite, up to three tries. The
//! result is a plain script the user reviews and saves as a check.

use std::fmt::Write as _;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::RunReport;
use ferricheck_core::{BrowserConfig, BrowserName, CheckConfig, RunStatus};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::audit;
use crate::api::checks::{Trial, enqueue_trial};
use crate::api::types::{Cursor, Page, non_empty};
use crate::auth::ProjectAccess;
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::{publish, wake_location};
use crate::state::AppState;

const MAX_ATTEMPTS: i16 = 3;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list, create))
    .routes(routes!(get_draft))
    .routes(routes!(retry))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
  pub id: Uuid,
  pub project_id: Uuid,
  pub project_slug: String,
  pub goal: String,
  pub url: String,
  /// `exploring`, `writing`, `trying`, `ready`, `failed`.
  pub status: String,
  pub script: Option<String>,
  pub error: Option<String>,
  pub attempts: i16,
  /// What happened at each step, for the user to follow along.
  pub transcript: serde_json::Value,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/drafts", tag = "drafts", params(("org" = String, Path), ("project" = String, Path), Cursor),
  responses((status = 200, body = Page<Draft>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<Draft>>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Draft,
    r#"SELECT d.id, d.project_id, p.slug AS project_slug, d.goal, d.url, d.status, d.script, d.error, d.attempts,
              d.transcript, d.created_at, d.updated_at
       FROM check_drafts d JOIN projects p ON p.id = d.project_id
       WHERE d.project_id = $1 AND d.id < $2
       ORDER BY d.id DESC LIMIT $3"#,
    access.project_id,
    cursor.before(),
    limit + 1,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(Page::from_overfetch(rows, limit, |row| row.id)))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/drafts/{id}", tag = "drafts",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Draft)))]
async fn get_draft(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Draft>> {
  let (_, _, id) = path;
  let draft = sqlx::query_as!(
    Draft,
    r#"SELECT d.id, d.project_id, p.slug AS project_slug, d.goal, d.url, d.status, d.script, d.error, d.attempts,
              d.transcript, d.created_at, d.updated_at
       FROM check_drafts d JOIN projects p ON p.id = d.project_id
       WHERE d.id = $1 AND d.project_id = $2"#,
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("draft"))?;
  Ok(Json(draft))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftInput {
  /// What a user should be able to do, in plain words.
  pub goal: String,
  pub url: String,
  /// Where to explore and try the script.
  pub location_id: Uuid,
  #[serde(default)]
  pub browser: BrowserName,
}

#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/drafts", tag = "drafts", params(("org" = String, Path), ("project" = String, Path)),
  request_body = DraftInput, responses((status = 202, body = Draft)))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<DraftInput>,
) -> ApiResult<(StatusCode, Json<Draft>)> {
  access.allow(ProjectAction::ChecksEdit)?;
  if state.ai.is_none() {
    return Err(ApiError::Unavailable("AI is not configured on this server".to_owned()));
  }
  let goal = non_empty("goal", &input.goal, 2000)?;
  let url = url::Url::parse(input.url.trim()).map_err(|e| ApiError::Unprocessable(format!("invalid URL: {e}")))?;
  if !matches!(url.scheme(), "http" | "https") {
    return Err(ApiError::Unprocessable("the URL must be http or https".to_owned()));
  }
  let mut tx = state.db.begin().await?;
  let usable = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM locations WHERE id = $2 AND id <> $3 AND (org_id IS NULL OR org_id = $1)
                      AND deleted_at IS NULL) AS "ok!""#,
    access.org_id,
    input.location_id,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_one(&mut *tx)
  .await?;
  if !usable {
    return Err(ApiError::invalid("locationId", "unknown location"));
  }
  crate::api::locations::refuse_paused(&mut *tx, &[input.location_id]).await?;
  let draft = sqlx::query_as!(
    Draft,
    r#"INSERT INTO check_drafts (org_id, project_id, goal, url, status, created_by, transcript)
       VALUES ($1, $2, $3, $4, 'exploring', $5, $6)
       RETURNING id, project_id, $7::text AS "project_slug!", goal, url, status, script, error, attempts, transcript,
                 created_at, updated_at"#,
    access.org_id,
    access.project_id,
    goal,
    url.as_str(),
    access.actor.user_id(),
    json!([{ "step": "explore", "at": Utc::now(), "locationId": input.location_id, "browser": input.browser }]),
    access.project_slug,
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO jobs (org_id, location_id, kind, trigger, payload, draft_id, created_by)
     VALUES ($1, $2, 'explore', 'draft', $3, $4, $5)",
    access.org_id,
    input.location_id,
    json!({ "url": url.as_str(), "browser": input.browser }),
    draft.id,
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  wake_location(&mut *tx, input.location_id).await?;
  audit::record(
    &mut *tx,
    &access,
    "draft.created",
    draft.id,
    json!({ "goal": draft.goal, "url": draft.url, "locationId": input.location_id }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::ACCEPTED, Json(draft)))
}

/// Starts a failed draft again from its page, with a fresh set of attempts,
/// at the location and in the browser it first ran in.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/drafts/{id}/retry", tag = "drafts",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)),
  responses((status = 202, body = Draft), (status = 409, description = "The draft has not failed")))]
async fn retry(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<(StatusCode, Json<Draft>)> {
  let (_, _, id) = path;
  access.allow(ProjectAction::ChecksEdit)?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    "SELECT status, url, transcript FROM check_drafts WHERE id = $1 AND project_id = $2 FOR UPDATE",
    id,
    access.project_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("draft"))?;
  if state.ai.is_none() {
    return Err(ApiError::Unavailable("AI is not configured on this server".to_owned()));
  }
  if row.status != "failed" {
    return Err(ApiError::Conflict(format!(
      "only a failed draft can be retried; this one is {}",
      row.status
    )));
  }
  let mut transcript = row.transcript.as_array().cloned().unwrap_or_default();
  let first = transcript.first().cloned().unwrap_or_default();
  let browser: BrowserName = serde_json::from_value(first["browser"].clone()).unwrap_or_default();
  let location = serde_json::from_value::<Uuid>(first["locationId"].clone()).ok();
  let usable = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM locations WHERE id = $1 AND id <> $3 AND (org_id IS NULL OR org_id = $2)
                      AND deleted_at IS NULL) AS "ok!""#,
    location,
    access.org_id,
    CONTROL_PLANE_LOCATION,
  )
  .fetch_one(&mut *tx)
  .await?;
  let Some(location) = location.filter(|_| usable) else {
    return Err(ApiError::Unprocessable(
      "the location this draft ran at is gone; start a new draft".to_owned(),
    ));
  };
  crate::api::locations::refuse_paused(&mut *tx, &[location]).await?;
  transcript.push(json!({ "step": "explore", "at": Utc::now(), "locationId": location, "browser": browser }));
  let draft = sqlx::query_as!(
    Draft,
    r#"UPDATE check_drafts SET status = 'exploring', script = NULL, error = NULL, attempts = 0, transcript = $2,
              updated_at = now()
       WHERE id = $1
       RETURNING id, project_id, $3::text AS "project_slug!", goal, url, status, script, error, attempts, transcript,
                 created_at, updated_at"#,
    id,
    serde_json::Value::Array(transcript),
    access.project_slug,
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "INSERT INTO jobs (org_id, location_id, kind, trigger, payload, draft_id, created_by)
     VALUES ($1, $2, 'explore', 'draft', $3, $4, $5)",
    access.org_id,
    location,
    json!({ "url": row.url, "browser": browser }),
    id,
    access.actor.user_id(),
  )
  .execute(&mut *tx)
  .await?;
  wake_location(&mut *tx, location).await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    "draft.updated",
    json!({ "draftId": id, "status": draft.status }),
  )
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "draft.retried",
    id,
    json!({ "locationId": location }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::ACCEPTED, Json(draft)))
}

/// Moves a draft forward after one of its jobs finished. Runs off the
/// request path: the model takes seconds.
pub fn advance(state: AppState, draft: Uuid, job: Uuid) {
  tokio::spawn(async move {
    if let Err(error) = step(&state, draft, job).await {
      tracing::warn!(%error, %draft, "draft step failed");
      let _ = fail(&state, draft, &format!("{error:#}")).await;
    }
  });
}

struct DraftRow {
  org_id: Uuid,
  project_id: Uuid,
  goal: String,
  url: String,
  script: Option<String>,
  attempts: i16,
  transcript: serde_json::Value,
  created_by: Option<Uuid>,
}

/// What the next write needs: the page snapshot, and the previous script
/// with how it failed when this is a rewrite.
type NextWrite = (String, Option<(String, String)>);

async fn step(state: &AppState, draft_id: Uuid, job_id: Uuid) -> anyhow::Result<()> {
  let ai = state
    .ai
    .as_ref()
    .ok_or_else(|| anyhow::anyhow!("AI is not configured"))?;
  let draft = sqlx::query_as!(
    DraftRow,
    "SELECT org_id, project_id, goal, url, script, attempts, transcript, created_by FROM check_drafts WHERE id = $1",
    draft_id
  )
  .fetch_one(&state.db)
  .await?;
  let job = sqlx::query!("SELECT kind, location_id, result FROM jobs WHERE id = $1", job_id)
    .fetch_one(&state.db)
    .await?;
  let report: RunReport = serde_json::from_value(job.result.unwrap_or_default())?;
  let mut transcript = draft.transcript.as_array().cloned().unwrap_or_default();
  let browser: BrowserName = transcript
    .first()
    .and_then(|first| serde_json::from_value(first["browser"].clone()).ok())
    .unwrap_or_default();

  let Some((snapshot, previous)) = judge(state, draft_id, &draft, &job.kind, report, &mut transcript).await? else {
    return Ok(());
  };
  update(
    state,
    &draft,
    draft_id,
    "writing",
    draft.script.as_deref(),
    None,
    &transcript,
  )
  .await?;
  let names: Vec<String> = crate::api::variables::resolve(&state.db, draft.org_id, Some(draft.project_id), None)
    .await?
    .into_iter()
    .map(|value| value.name)
    .collect();
  let script = ai
    .write_check(
      &draft.goal,
      &draft.url,
      &snapshot,
      &names,
      previous.as_ref().map(|(s, e)| (s.as_str(), e.as_str())),
    )
    .await?;
  transcript.push(json!({ "step": "wrote", "at": Utc::now(), "script": script }));
  sqlx::query!(
    "UPDATE check_drafts SET attempts = attempts + 1 WHERE id = $1",
    draft_id
  )
  .execute(&state.db)
  .await?;
  update(state, &draft, draft_id, "trying", Some(&script), None, &transcript).await?;
  let config = CheckConfig::Browser(Box::new(BrowserConfig {
    script,
    style: ferricheck_core::ScriptStyle::Script,
    browser,
    browsers: Vec::new(),
    capture: ferricheck_core::capture::CapturePolicy::default(),
    context: ferricheck_core::BrowserContext::default(),
    tls: ferricheck_core::TlsOptions::default(),
    trace_hosts: Vec::new(),
    visual: ferricheck_core::visual::VisualOptions::default(),
    metric_budgets: Vec::new(),
  }));
  enqueue_trial(
    state,
    draft.org_id,
    Trial {
      location: job.location_id,
      config: &config,
      timeout_ms: Some(90_000),
      project: draft.project_id,
      environment: None,
      variables: std::collections::BTreeMap::new(),
      draft: Some(draft_id),
      user: draft.created_by,
      audit: None,
      env: Vec::new(),
      tunnel: None,
      labels: Vec::new(),
    },
  )
  .await
  .map_err(|e| anyhow::anyhow!("{e}"))?;
  Ok(())
}

/// Records what the finished job says. `None` when the draft is settled
/// (ready, or out of attempts); otherwise what to write next.
async fn judge(
  state: &AppState,
  draft_id: Uuid,
  draft: &DraftRow,
  job_kind: &str,
  report: RunReport,
  transcript: &mut Vec<serde_json::Value>,
) -> anyhow::Result<Option<NextWrite>> {
  if job_kind == "explore" {
    let (RunStatus::Passed, Some(snapshot)) = (report.status, report.detail.snapshot) else {
      let reason = format!("could not open {}: {}", draft.url, report.error.unwrap_or_default());
      fail(state, draft_id, &reason).await?;
      return Ok(None);
    };
    transcript.push(json!({ "step": "explored", "at": Utc::now(), "snapshot": truncate(&snapshot, 60_000) }));
    return Ok(Some((snapshot, None)));
  }
  let script = draft.script.clone().unwrap_or_default();
  if report.status == RunStatus::Passed {
    transcript.push(json!({ "step": "passed", "at": Utc::now(), "durationMs": report.duration_ms }));
    update(state, draft, draft_id, "ready", Some(&script), None, transcript).await?;
    return Ok(None);
  }
  let failure = failure_text(&report);
  transcript.push(json!({ "step": "failed", "at": Utc::now(), "error": failure }));
  if draft.attempts >= MAX_ATTEMPTS {
    update(
      state,
      draft,
      draft_id,
      "failed",
      Some(&script),
      Some(&failure),
      transcript,
    )
    .await?;
    return Ok(None);
  }
  // A retried draft explores again; its latest look at the page counts.
  let snapshot = transcript
    .iter()
    .rev()
    .find(|entry| entry["step"] == "explored")
    .and_then(|entry| entry["snapshot"].as_str())
    .unwrap_or("")
    .to_owned();
  Ok(Some((snapshot, Some((script, failure)))))
}

fn failure_text(report: &RunReport) -> String {
  let mut text = report.error.clone().unwrap_or_default();
  for test in &report.detail.tests {
    if let Some(error) = &test.error {
      let _ = write!(text, "\n{}: {error}", test.title);
    }
  }
  if let Some(log) = &report.detail.log {
    text.push_str("\n\nOutput:\n");
    text.push_str(truncate(log, 4_000));
  }
  text
}

fn truncate(text: &str, max: usize) -> &str {
  if text.len() <= max {
    return text;
  }
  let mut end = max;
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  &text[..end]
}

async fn update(
  state: &AppState,
  draft: &DraftRow,
  id: Uuid,
  status: &str,
  script: Option<&str>,
  error: Option<&str>,
  transcript: &[serde_json::Value],
) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE check_drafts SET status = $2, script = $3, error = $4, transcript = $5, updated_at = now() WHERE id = $1",
    id,
    status,
    script,
    error,
    serde_json::Value::Array(transcript.to_vec()),
  )
  .execute(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    draft.org_id,
    Some(draft.project_id),
    "draft.updated",
    json!({ "draftId": id, "status": status }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

pub(crate) async fn fail(state: &AppState, id: Uuid, error: &str) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let draft = sqlx::query!(
    "UPDATE check_drafts SET status = 'failed', error = $2, updated_at = now() WHERE id = $1 RETURNING org_id, project_id",
    id,
    error
  )
  .fetch_one(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    draft.org_id,
    Some(draft.project_id),
    "draft.updated",
    json!({ "draftId": id, "status": "failed" }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}
