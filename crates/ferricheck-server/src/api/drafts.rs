//! Checks written by the model. A draft explores its start page through a
//! browser session of its own (so its page shows the browser live while it
//! explores, and the session's replay after), has the model write a script
//! from what is there, tries the script on the runner as a test of an
//! unsaved check, and feeds any failure back for a rewrite, up to three
//! tries. The result is a plain script the user reviews and saves as a
//! check.

use std::fmt::Write as _;

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ferricheck_core::protocol::RunReport;
use ferricheck_core::text::prefix_bytes;
use ferricheck_core::{BrowserConfig, BrowserName, CheckConfig, RunStatus};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::ai::{Attempt, Caller, DraftContext, Feature, Written};
use crate::api::audit;
use crate::api::checks::{Trial, enqueue_trial};
use crate::api::sessions::{self, NewSession};
use crate::api::types::{Cursor, Page, ProjectFacet, non_empty};
use crate::auth::{OrgAccess, ProjectAccess, Within};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

const MAX_ATTEMPTS: i16 = 3;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_org))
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
  /// The browser session its latest exploration ran in: live while it
  /// explores, then its replay.
  pub session_id: Option<Uuid>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

/// List AI drafts.
///
/// The project's drafts, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/drafts", tag = "drafts", params(("org" = String, Path), ("project" = String, Path), Cursor),
  responses((status = 200, body = Page<Draft>)))]
async fn list(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(cursor): Query<Cursor>,
) -> ApiResult<Json<Page<Draft>>> {
  Ok(Json(drafts(&state, &Within::project(&access), &cursor).await?))
}

/// List AI drafts across projects.
///
/// The drafts of every project the caller reaches, or of those `project`
/// names, newest first.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/drafts", tag = "drafts", params(("org" = String, Path), Cursor, ProjectFacet),
  responses((status = 200, body = Page<Draft>)))]
async fn list_org(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(cursor): Query<Cursor>,
  crate::extract::Query(facet): crate::extract::Query<ProjectFacet>,
) -> ApiResult<Json<Page<Draft>>> {
  let within = Within::reached(&state, &access, &facet.project).await?;
  Ok(Json(drafts(&state, &within, &cursor).await?))
}

async fn drafts(state: &AppState, within: &Within, cursor: &Cursor) -> ApiResult<Page<Draft>> {
  let limit = cursor.limit();
  let rows = sqlx::query_as!(
    Draft,
    r#"SELECT d.id, d.project_id, p.slug AS project_slug, d.goal, d.url, d.status, d.script, d.error, d.attempts,
              d.transcript, d.session_id, d.created_at, d.updated_at
       FROM check_drafts d JOIN projects p ON p.id = d.project_id
       WHERE ($4::uuid IS NULL OR p.org_id = $4) AND p.deleted_at IS NULL
         AND ($1::uuid[] IS NULL OR d.project_id = ANY($1)) AND d.id < $2
       ORDER BY d.id DESC LIMIT $3"#,
    within.projects(),
    cursor.before(),
    limit + 1,
    within.org(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Page::from_overfetch(rows, limit, |row| row.id))
}

/// Get an AI draft.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/drafts/{id}", tag = "drafts",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = Draft)))]
async fn get_draft(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<Draft>> {
  let (_, _, id) = path;
  Ok(Json(one(&state, &access, id).await?))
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

/// Start an AI draft.
///
/// Counts against the organization's monthly AI allowance.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/drafts", tag = "drafts", params(("org" = String, Path), ("project" = String, Path)),
  request_body = DraftInput, responses((status = 202, body = Draft),
    (status = 429, description = "`ai_allowance_spent`: the month's AI allowance is spent")))]
async fn create(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(input): Json<DraftInput>,
) -> ApiResult<(StatusCode, Json<Draft>)> {
  access.allow(ProjectAction::ChecksEdit)?;
  let Some(ai) = &state.ai else {
    return Err(ApiError::NotConfigured(
      "AI is not configured on this server".to_owned(),
    ));
  };
  ai.allowance(access.org_id).await?;
  let goal = non_empty("goal", &input.goal, 2000)?;
  let url = url::Url::parse(input.url.trim()).map_err(|e| ApiError::Unprocessable(format!("invalid URL: {e}")))?;
  if !matches!(url.scheme(), "http" | "https") {
    return Err(ApiError::Unprocessable("the URL must be http or https".to_owned()));
  }
  let mut tx = state.db.begin().await?;
  let draft = sqlx::query_scalar!(
    "INSERT INTO check_drafts (org_id, project_id, goal, url, status, created_by, transcript)
     VALUES ($1, $2, $3, $4, 'exploring', $5, $6)
     RETURNING id",
    access.org_id,
    access.project_id,
    goal,
    url.as_str(),
    access.actor.user_id(),
    json!([{ "step": "explore", "at": Utc::now(), "locationId": input.location_id, "browser": input.browser }]),
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "draft.created",
    draft,
    json!({ "goal": goal, "url": url.as_str(), "locationId": input.location_id }),
  )
  .await?;
  tx.commit().await?;
  // A draft whose browser cannot start now is not kept: the refusal says
  // why, as a session's does.
  if let Err(error) = explore(&state, &access, input.location_id, &url, draft).await {
    sqlx::query!("DELETE FROM check_drafts WHERE id = $1", draft)
      .execute(&state.db)
      .await?;
    return Err(error);
  }
  Ok((StatusCode::ACCEPTED, Json(one(&state, &access, draft).await?)))
}

async fn one(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<Draft> {
  sqlx::query_as!(
    Draft,
    r#"SELECT d.id, d.project_id, p.slug AS project_slug, d.goal, d.url, d.status, d.script, d.error, d.attempts,
              d.transcript, d.session_id, d.created_at, d.updated_at
       FROM check_drafts d JOIN projects p ON p.id = d.project_id
       WHERE d.id = $1 AND d.project_id = $2"#,
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("draft"))
}

/// Retry an AI draft.
///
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
  let Some(ai) = &state.ai else {
    return Err(ApiError::NotConfigured(
      "AI is not configured on this server".to_owned(),
    ));
  };
  ai.allowance(access.org_id).await?;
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
  let url = url::Url::parse(&row.url).map_err(|e| ApiError::Unprocessable(format!("invalid URL: {e}")))?;
  transcript.push(json!({ "step": "explore", "at": Utc::now(), "locationId": location, "browser": browser }));
  let draft = sqlx::query_as!(
    Draft,
    r#"UPDATE check_drafts SET status = 'exploring', script = NULL, error = NULL, attempts = 0, transcript = $2,
              session_id = NULL, updated_at = now()
       WHERE id = $1
       RETURNING id, project_id, $3::text AS "project_slug!", goal, url, status, script, error, attempts, transcript,
                 session_id, created_at, updated_at"#,
    id,
    serde_json::Value::Array(transcript),
    access.project_slug,
  )
  .fetch_one(&mut *tx)
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::DraftUpdated,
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
  if let Err(error) = explore(&state, &access, location, &url, id).await {
    let _ = fail(&state, id, &format!("could not start exploring: {error}")).await;
    return Err(error);
  }
  Ok((StatusCode::ACCEPTED, Json(one(&state, &access, draft.id).await?)))
}

/// Opens the session draft `draft` explores `url` in, at `location`, as the
/// person who asked for the draft.
async fn explore(
  state: &AppState,
  access: &ProjectAccess,
  location: Uuid,
  url: &url::Url,
  draft: Uuid,
) -> ApiResult<Uuid> {
  sessions::open(
    state,
    access,
    NewSession {
      location_id: location,
      tunnel_id: None,
      kind: ferricheck_core::SessionKind::Ferridriver,
      browser: ferricheck_core::BrowserName::Chromium,
      recorder: false,
      url: Some(url.as_str().to_owned()),
      device: None,
      viewport: None,
      name: Some(format!("AI draft: {}", url.host_str().unwrap_or("page"))),
      idle_seconds: None,
      max_seconds: None,
      labels: std::collections::BTreeMap::new(),
      record: None,
      browser_file: None,
      profile: None,
      profile_read_only: false,
      proxy: None,
      draft: Some(draft),
    },
  )
  .await
}

/// Moves a draft forward after a test of its script finished. Runs off the
/// request path: the model takes seconds.
pub fn advance(state: AppState, draft: Uuid, job: Uuid) {
  tokio::spawn(async move {
    if let Err(error) = tried(&state, draft, job).await {
      tracing::warn!(%error, %draft, "draft step failed");
      let _ = fail(&state, draft, &format!("{error:#}")).await;
    }
  });
}

/// A draft's session read its page: the model writes from it. Claimed so
/// one replica moves the draft on, whichever hears of it.
pub(crate) async fn explored(state: &AppState, session: Uuid, snapshot: String) {
  let claimed = sqlx::query_scalar!(
    "UPDATE check_drafts SET status = 'writing', updated_at = now()
     WHERE session_id = $1 AND status = 'exploring' RETURNING id",
    session,
  )
  .fetch_optional(&state.db)
  .await;
  let draft = match claimed {
    Ok(Some(draft)) => draft,
    Ok(None) => return,
    Err(error) => {
      tracing::warn!(%error, %session, "could not move a draft on");
      return;
    },
  };
  let state = state.clone();
  tokio::spawn(async move {
    let result = async {
      let row = load_row(&state, draft).await?;
      let mut transcript = row.transcript.as_array().cloned().unwrap_or_default();
      transcript.push(json!({ "step": "explored", "at": Utc::now(), "snapshot": prefix_bytes(&snapshot, 60_000) }));
      write(&state, draft, &row, &snapshot, &mut transcript).await
    }
    .await;
    if let Err(error) = result {
      tracing::warn!(%error, %draft, "draft step failed");
      let _ = fail(&state, draft, &format!("{error:#}")).await;
    }
  });
}

/// A draft's session ended without reading its page: the draft fails with
/// why.
pub(crate) async fn session_ended(state: &AppState, session: Uuid, reason: &str) {
  let draft = sqlx::query_scalar!(
    "SELECT id FROM check_drafts WHERE session_id = $1 AND status = 'exploring'",
    session
  )
  .fetch_optional(&state.db)
  .await;
  if let Ok(Some(draft)) = draft
    && let Err(error) = fail(state, draft, &format!("could not explore the page: {reason}")).await
  {
    tracing::warn!(%error, %draft, "could not fail a draft");
  }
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

async fn load_row(state: &AppState, id: Uuid) -> sqlx::Result<DraftRow> {
  sqlx::query_as!(
    DraftRow,
    "SELECT org_id, project_id, goal, url, script, attempts, transcript, created_by FROM check_drafts WHERE id = $1",
    id
  )
  .fetch_one(&state.db)
  .await
}

/// A test of the draft's script finished: ready when it passed, written
/// again with how it failed while attempts are left, failed otherwise.
async fn tried(state: &AppState, draft_id: Uuid, job_id: Uuid) -> anyhow::Result<()> {
  let draft = load_row(state, draft_id).await?;
  let job = sqlx::query!("SELECT result FROM jobs WHERE id = $1", job_id)
    .fetch_one(&state.db)
    .await?;
  let report: RunReport = serde_json::from_value(job.result.unwrap_or_default())?;
  let mut transcript = draft.transcript.as_array().cloned().unwrap_or_default();
  let script = draft.script.clone().unwrap_or_default();
  if report.status == RunStatus::Passed {
    transcript.push(json!({ "step": "passed", "at": Utc::now(), "durationMs": report.duration_ms }));
    update(state, &draft, draft_id, "ready", Some(&script), None, &transcript).await?;
    return Ok(());
  }
  let failure = failure_text(&report);
  transcript.push(json!({ "step": "failed", "at": Utc::now(), "error": failure }));
  if draft.attempts >= MAX_ATTEMPTS {
    transcript.push(json!({ "step": "stopped", "at": Utc::now(), "reason": "attempts" }));
    update(
      state,
      &draft,
      draft_id,
      "failed",
      Some(&script),
      Some(&failure),
      &transcript,
    )
    .await?;
    return Ok(());
  }
  // A retried draft explores again; its latest look at the page counts.
  let snapshot = transcript
    .iter()
    .rev()
    .find(|entry| entry["step"] == "explored")
    .and_then(|entry| entry["snapshot"].as_str())
    .unwrap_or("")
    .to_owned();
  write(state, draft_id, &draft, &snapshot, &mut transcript).await
}

/// The scripts written since the draft last explored its page, each with
/// how its run failed, oldest first.
fn attempts(transcript: &[serde_json::Value]) -> Vec<Attempt> {
  let since = transcript
    .iter()
    .rposition(|entry| entry["step"] == "explore")
    .map_or(0, |at| at + 1);
  let text = |entry: &serde_json::Value, field: &str| entry[field].as_str().unwrap_or_default().to_owned();
  let mut attempts = Vec::new();
  let mut written = None;
  for entry in &transcript[since..] {
    match entry["step"].as_str() {
      Some("wrote") => written = Some((text(entry, "script"), text(entry, "summary"))),
      Some("failed") => {
        if let Some((script, summary)) = written.take() {
          attempts.push(Attempt {
            script,
            summary,
            failure: text(entry, "error"),
          });
        }
      },
      _ => {},
    }
  }
  attempts
}

/// What a draft does with what the model wrote.
enum Next {
  Try {
    script: String,
    summary: String,
  },
  /// The draft fails, with the transcript's step saying why.
  Stop {
    step: serde_json::Value,
    error: String,
    script: Option<String>,
  },
}

/// Stops the draft when the model judges the goal cannot be checked, or
/// writes a script it already tried, which would fail the same way.
fn next(written: Written, attempts: &[Attempt]) -> Next {
  match written {
    Written::Impossible(why) => Next::Stop {
      error: format!("The goal cannot be checked on this site: {why}"),
      step: json!({ "step": "stopped", "at": Utc::now(), "reason": "impossible", "error": why }),
      script: None,
    },
    Written::Script { script, summary } => match attempts.last() {
      Some(last) if attempts.iter().any(|tried| tried.script.trim() == script.trim()) => Next::Stop {
        error: format!(
          "The model found no fix: it wrote a script it had already tried. The last run failed with: {}",
          last.failure
        ),
        step: json!({ "step": "stopped", "at": Utc::now(), "reason": "repeated" }),
        script: Some(script),
      },
      _ => Next::Try { script, summary },
    },
  }
}

/// Has the model write the draft's script from the page, or again from how
/// the tries so far failed, and tries it as a test of an unsaved check at
/// the location the draft explored from, unless [`next`] stops the draft.
async fn write(
  state: &AppState,
  draft_id: Uuid,
  draft: &DraftRow,
  snapshot: &str,
  transcript: &mut Vec<serde_json::Value>,
) -> anyhow::Result<()> {
  let ai = state
    .ai
    .as_ref()
    .ok_or_else(|| anyhow::anyhow!("AI is not configured"))?;
  let first = transcript
    .iter()
    .rev()
    .find(|entry| entry["step"] == "explore")
    .cloned()
    .unwrap_or_default();
  let browser: BrowserName = serde_json::from_value(first["browser"].clone()).unwrap_or_default();
  let location: Uuid = serde_json::from_value(first["locationId"].clone())?;
  update(
    state,
    draft,
    draft_id,
    "writing",
    draft.script.as_deref(),
    None,
    transcript,
  )
  .await?;
  let names: Vec<String> = crate::api::variables::resolve(&state.db, draft.org_id, Some(draft.project_id), None)
    .await?
    .into_iter()
    .map(|value| value.name)
    .collect();
  let caller = Caller {
    org: draft.org_id,
    project: draft.project_id,
    feature: Feature::Draft,
    subject: draft_id,
  };
  let attempts = attempts(transcript);
  let written = ai
    .write_check(
      &caller,
      &DraftContext {
        goal: &draft.goal,
        url: &draft.url,
        snapshot,
        names: &names,
        attempts: &attempts,
      },
    )
    .await?;
  let (script, summary) = match next(written, &attempts) {
    Next::Try { script, summary } => (script, summary),
    Next::Stop { step, error, script } => {
      transcript.push(step);
      let script = script.or_else(|| draft.script.clone());
      update(
        state,
        draft,
        draft_id,
        "failed",
        script.as_deref(),
        Some(&error),
        transcript,
      )
      .await?;
      return Ok(());
    },
  };
  transcript.push(json!({ "step": "wrote", "at": Utc::now(), "script": script, "summary": summary }));
  sqlx::query!(
    "UPDATE check_drafts SET attempts = attempts + 1 WHERE id = $1",
    draft_id
  )
  .execute(&state.db)
  .await?;
  update(state, draft, draft_id, "trying", Some(&script), None, transcript).await?;
  try_script(state, draft_id, draft, script, browser, location).await
}

/// Runs `script` as a test of an unsaved check at the location the draft
/// explored from.
async fn try_script(
  state: &AppState,
  draft_id: Uuid,
  draft: &DraftRow,
  script: String,
  browser: BrowserName,
  location: Uuid,
) -> anyhow::Result<()> {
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
      location,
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

fn failure_text(report: &RunReport) -> String {
  let mut text = report.error.clone().unwrap_or_default();
  for test in &report.detail.tests {
    if let Some(error) = &test.error {
      let _ = write!(text, "\n{}: {error}", test.title);
    }
  }
  if let Some(log) = &report.detail.log {
    text.push_str("\n\nOutput:\n");
    text.push_str(prefix_bytes(log, 4_000));
  }
  text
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
    EventKind::DraftUpdated,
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
    EventKind::DraftUpdated,
    json!({ "draftId": id, "status": "failed" }),
  )
  .await?;
  tx.commit().await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn tries_count_from_the_latest_look_at_the_page() {
    let transcript = vec![
      json!({ "step": "explore" }),
      json!({ "step": "explored" }),
      json!({ "step": "wrote", "script": "first", "summary": "One." }),
      json!({ "step": "failed", "error": "first failed" }),
      json!({ "step": "explore" }),
      json!({ "step": "explored" }),
      json!({ "step": "wrote", "script": "second", "summary": "Two." }),
      json!({ "step": "failed", "error": "second failed" }),
      json!({ "step": "wrote", "script": "third", "summary": "Three." }),
    ];
    assert_eq!(
      attempts(&transcript),
      [Attempt {
        script: "second".to_owned(),
        summary: "Two.".to_owned(),
        failure: "second failed".to_owned(),
      }],
      "a retry starts afresh, and a script still running has no failure yet"
    );
  }

  #[test]
  fn a_draft_stops_rather_than_repeat_itself() {
    let tried = [Attempt {
      script: "await page.goto('https://shop.example.com/');\n".to_owned(),
      summary: String::new(),
      failure: "Step 1 failed".to_owned(),
    }];
    let again = Written::Script {
      script: "await page.goto('https://shop.example.com/');".to_owned(),
      summary: String::new(),
    };
    assert!(matches!(next(again, &tried), Next::Stop { step, .. } if step["reason"] == "repeated"));
    let new = Written::Script {
      script: "await page.goto('https://shop.example.com/cart');\n".to_owned(),
      summary: String::new(),
    };
    assert!(matches!(next(new, &tried), Next::Try { .. }));
    let Next::Stop { error, step, script } = next(Written::Impossible("No checkout here.".to_owned()), &[]) else {
      panic!("an impossible goal stops the draft");
    };
    assert_eq!(error, "The goal cannot be checked on this site: No checkout here.");
    assert_eq!(step["reason"], "impossible");
    assert!(script.is_none());
  }
}
