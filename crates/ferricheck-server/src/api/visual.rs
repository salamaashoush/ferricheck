//! Visual review: the screenshot comparisons of a suite run or a browser
//! check, their images, approving and rejecting them, a project's baselines
//! and merging a branch's into the default branch.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::{audit, confirm};
use crate::auth::{Actor, OrgAccess};
use crate::engine::visual::{self as engine, Decision, MergedBaseline, ReviewOutcome, Reviewer, VisualSettings};
use crate::error::{ApiError, ApiResult};
use crate::events::publish;
use crate::state::AppState;
use crate::storage::Storage;

/// The most comparisons one review decides.
const MAX_REVIEW: usize = 500;
/// The most comparisons one list returns.
const MAX_LIST: i64 = 1000;
/// An API key deciding more than this many at once confirms first, as a
/// wide change does; an agent always does.
const WIDE_REVIEW: usize = 10;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_comparisons))
    .routes(routes!(get_comparison))
    .routes(routes!(comparison_image))
    .routes(routes!(review))
    .routes(routes!(list_baselines))
    .routes(routes!(merge_baselines))
    .routes(routes!(get_settings, put_settings))
}

/// Which images a comparison has.
#[derive(Debug, Clone, Copy, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonImages {
  pub actual: bool,
  pub expected: bool,
  pub diff: bool,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VisualComparison {
  pub id: Uuid,
  pub project_id: Uuid,
  pub test_id: Uuid,
  /// The file, each enclosing `describe`, the test.
  pub title_path: Vec<String>,
  pub file: String,
  pub line: Option<i32>,
  /// ferridriver's own project, when the suite has several.
  pub config_project: String,
  /// The screenshot's name, as the test gave it.
  pub name: String,
  pub browser: String,
  /// Where the browser rendered: `linux-x64`, `darwin-arm64`.
  pub platform: String,
  /// The branch the run's baselines came from.
  pub branch: String,
  /// The branch the baseline compared against was found on.
  pub baseline_branch: Option<String>,
  /// Baselines live in ferricheck, so this can be approved.
  pub managed: bool,
  /// `passed`, `changed`, `new` or `missing`.
  pub status: String,
  /// The comparison failed its test.
  pub failed: bool,
  pub message: Option<String>,
  pub diff_pixels: Option<i64>,
  /// The share of pixels that differ.
  pub diff_ratio: Option<f64>,
  pub width: Option<i32>,
  pub height: Option<i32>,
  /// The colour tolerance per pixel the comparison used, when set.
  pub threshold: Option<f64>,
  pub max_diff_pixels: Option<i64>,
  pub max_diff_pixel_ratio: Option<f64>,
  pub images: ComparisonImages,
  /// `unreviewed`, `approved` or `rejected`; absent for a comparison
  /// nobody decides on.
  pub review: Option<String>,
  /// `session`, `api_key`, `oidc`, `mcp` or `system`.
  pub review_via: Option<String>,
  pub reviewed_by: Option<String>,
  pub reviewed_at: Option<DateTime<Utc>>,
  pub review_comment: Option<String>,
  pub suite_run_id: Option<Uuid>,
  pub run_id: Option<Uuid>,
  pub check_id: Option<Uuid>,
  /// The attempt the screenshot was taken in, from 1.
  pub attempt: i16,
  pub created_at: DateTime<Utc>,
}

/// Comparisons by what they found and what was decided.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VisualSummary {
  pub total: i64,
  pub passed: i64,
  pub changed: i64,
  pub new: i64,
  pub missing: i64,
  pub unreviewed: i64,
  pub approved: i64,
  pub rejected: i64,
}

impl VisualSummary {
  /// Changes nobody has decided on, and screenshots that could not be
  /// judged: what keeps a run from being visually clean.
  #[must_use]
  pub const fn outstanding(&self) -> i64 {
    self.unreviewed + self.rejected + self.missing
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VisualComparisons {
  pub items: Vec<VisualComparison>,
  pub summary: VisualSummary,
  /// The page reviewing them in the web app.
  pub url: Option<String>,
}

#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ComparisonFilter {
  pub suite_run: Option<Uuid>,
  /// A browser check's comparisons, newest first.
  pub check: Option<Uuid>,
  /// One monitor run's.
  pub run: Option<Uuid>,
  /// Comma-separated: `passed`, `changed`, `new`, `missing`. Defaults to
  /// everything but `passed`.
  pub status: Option<String>,
  /// `unreviewed`, `approved` or `rejected`.
  pub review: Option<String>,
}

fn statuses(given: Option<&str>) -> ApiResult<Vec<String>> {
  let Some(given) = given.filter(|s| !s.trim().is_empty()) else {
    return Ok(vec!["changed".into(), "new".into(), "missing".into()]);
  };
  given
    .split(',')
    .map(|status| {
      let status = status.trim();
      if matches!(status, "passed" | "changed" | "new" | "missing") {
        Ok(status.to_owned())
      } else {
        Err(ApiError::invalid(
          "status",
          format!("`{status}` is not passed, changed, new or missing"),
        ))
      }
    })
    .collect()
}

/// The screenshot comparisons of one suite run, one browser check (newest
/// first) or one monitor run, with counts of all of them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/visual/comparisons", tag = "visual",
  params(("org" = String, Path), ComparisonFilter), responses((status = 200, body = VisualComparisons)))]
async fn list_comparisons(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<ComparisonFilter>,
) -> ApiResult<Json<VisualComparisons>> {
  if filter.suite_run.is_none() && filter.check.is_none() && filter.run.is_none() {
    return Err(ApiError::invalid("suiteRun", "name a suite run, a check or a run"));
  }
  let statuses = statuses(filter.status.as_deref())?;
  if let Some(review) = filter.review.as_deref()
    && !matches!(review, "unreviewed" | "approved" | "rejected")
  {
    return Err(ApiError::invalid("review", "unreviewed, approved or rejected"));
  }
  let ids = sqlx::query_scalar!(
    r#"SELECT c.id FROM visual_comparisons c
       WHERE c.org_id = $1 AND ($2::uuid IS NULL OR c.suite_run_id = $2) AND ($3::uuid IS NULL OR c.check_id = $3)
         AND ($4::uuid IS NULL OR c.run_id = $4) AND c.status = ANY($5) AND ($6::text IS NULL OR c.review = $6)
         AND ($7::uuid[] IS NULL OR c.project_id = ANY($7))
       ORDER BY c.id DESC LIMIT $8"#,
    access.org_id,
    filter.suite_run,
    filter.check,
    filter.run,
    &statuses,
    filter.review,
    access.visible(),
    MAX_LIST,
  )
  .fetch_all(&state.db)
  .await?;
  let mut items = load(&state, &access, &ids).await?;
  // A run reads as its tests do, by file and title; a check's history newest first.
  if filter.check.is_none() {
    items.sort_by(|a, b| (&a.file, &a.title_path, &a.name, a.id).cmp(&(&b.file, &b.title_path, &b.name, b.id)));
  }
  let summary = summary(&state, &access, filter.suite_run, filter.check, filter.run).await?;
  let url = match (filter.suite_run, filter.check) {
    (Some(run), _) => Some(state.config.link(&format!("/{}/suites/{run}/visual", access.slug))),
    (None, Some(check)) => Some(state.config.link(&format!("/{}/checks/{check}/visual", access.slug))),
    _ => None,
  };
  Ok(Json(VisualComparisons { items, summary, url }))
}

/// Counts of a scope's comparisons.
pub async fn summary(
  state: &AppState,
  access: &OrgAccess,
  suite_run: Option<Uuid>,
  check: Option<Uuid>,
  run: Option<Uuid>,
) -> ApiResult<VisualSummary> {
  let row = sqlx::query!(
    r#"SELECT count(*) AS "total!",
              count(*) FILTER (WHERE status = 'passed') AS "passed!",
              count(*) FILTER (WHERE status = 'changed') AS "changed!",
              count(*) FILTER (WHERE status = 'new') AS "new!",
              count(*) FILTER (WHERE status = 'missing') AS "missing!",
              count(*) FILTER (WHERE review = 'unreviewed') AS "unreviewed!",
              count(*) FILTER (WHERE review = 'approved') AS "approved!",
              count(*) FILTER (WHERE review = 'rejected') AS "rejected!"
       FROM visual_comparisons
       WHERE org_id = $1 AND ($2::uuid IS NULL OR suite_run_id = $2) AND ($3::uuid IS NULL OR check_id = $3)
         AND ($4::uuid IS NULL OR run_id = $4) AND ($5::uuid[] IS NULL OR project_id = ANY($5))"#,
    access.org_id,
    suite_run,
    check,
    run,
    access.visible(),
  )
  .fetch_one(&state.db)
  .await?;
  Ok(VisualSummary {
    total: row.total,
    passed: row.passed,
    changed: row.changed,
    new: row.new,
    missing: row.missing,
    unreviewed: row.unreviewed,
    approved: row.approved,
    rejected: row.rejected,
  })
}

/// The comparisons `ids` the caller sees, in that order.
async fn load(state: &AppState, access: &OrgAccess, ids: &[Uuid]) -> ApiResult<Vec<VisualComparison>> {
  let rows = sqlx::query!(
    r#"SELECT c.id, c.project_id, c.test_id, t.title_path, t.file, t.line, t.config_project, c.name, c.browser,
              c.platform, c.branch, c.baseline_branch, c.managed, c.status, c.failed, c.message, c.diff_pixels,
              c.diff_ratio, c.width, c.height, c.threshold, c.max_diff_pixels, c.max_diff_pixel_ratio,
              c.actual_digest IS NOT NULL AS "has_actual!", c.expected_digest IS NOT NULL AS "has_expected!",
              c.diff_digest IS NOT NULL AS "has_diff!", c.review, c.review_via, c.reviewed_by_name,
              c.reviewed_at, c.review_comment, c.suite_run_id, c.run_id, c.check_id, r.attempt, c.created_at
       FROM unnest($1::uuid[]) WITH ORDINALITY AS x(id, n)
       JOIN visual_comparisons c ON c.id = x.id
       JOIN tests t ON t.id = c.test_id
       JOIN test_results r ON r.id = c.test_result_id
       WHERE c.org_id = $2 AND ($3::uuid[] IS NULL OR c.project_id = ANY($3))
       ORDER BY x.n"#,
    ids,
    access.org_id,
    access.visible(),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(
    rows
      .into_iter()
      .map(|row| VisualComparison {
        id: row.id,
        project_id: row.project_id,
        test_id: row.test_id,
        title_path: row.title_path,
        file: row.file,
        line: row.line,
        config_project: row.config_project,
        name: row.name,
        browser: row.browser,
        platform: row.platform,
        branch: row.branch,
        baseline_branch: row.baseline_branch,
        managed: row.managed,
        status: row.status,
        failed: row.failed,
        message: row.message,
        diff_pixels: row.diff_pixels,
        diff_ratio: row.diff_ratio,
        width: row.width,
        height: row.height,
        threshold: row.threshold,
        max_diff_pixels: row.max_diff_pixels,
        max_diff_pixel_ratio: row.max_diff_pixel_ratio,
        images: ComparisonImages {
          actual: row.has_actual,
          expected: row.has_expected,
          diff: row.has_diff,
        },
        review: row.review,
        review_via: row.review_via,
        reviewed_by: row.reviewed_by_name,
        reviewed_at: row.reviewed_at,
        review_comment: row.review_comment,
        suite_run_id: row.suite_run_id,
        run_id: row.run_id,
        check_id: row.check_id,
        attempt: row.attempt + 1,
        created_at: row.created_at,
      })
      .collect(),
  )
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/visual/comparisons/{id}", tag = "visual",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = VisualComparison)))]
async fn get_comparison(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<VisualComparison>> {
  let (_, id) = path;
  load(&state, &access, &[id])
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("comparison"))
}

/// One of a comparison's images: `actual` (the screenshot taken),
/// `expected` (the baseline) or `diff`. Named by content, so it never
/// changes and a browser keeps it.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/visual/comparisons/{id}/images/{kind}", tag = "visual",
  params(("org" = String, Path), ("id" = Uuid, Path), ("kind" = String, Path)),
  responses((status = 200, content_type = "image/png"), (status = 304)))]
async fn comparison_image(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid, String)>,
  headers: HeaderMap,
) -> ApiResult<Response> {
  let (_, id, kind) = path;
  let row = sqlx::query!(
    "SELECT actual_digest, expected_digest, diff_digest FROM visual_comparisons
     WHERE id = $1 AND org_id = $2 AND ($3::uuid[] IS NULL OR project_id = ANY($3))",
    id,
    access.org_id,
    access.visible(),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("comparison"))?;
  let digest = match kind.as_str() {
    "actual" => row.actual_digest,
    "expected" => row.expected_digest,
    "diff" => row.diff_digest,
    _ => return Err(ApiError::NotFound("image")),
  }
  .ok_or(ApiError::NotFound("image"))?;
  let etag = format!("\"{digest}\"");
  let cache = "private, max-age=31536000, immutable";
  if headers
    .get(header::IF_NONE_MATCH)
    .and_then(|value| value.to_str().ok())
    .is_some_and(|value| value == etag)
  {
    return Response::builder()
      .status(StatusCode::NOT_MODIFIED)
      .header(header::ETAG, etag)
      .header(header::CACHE_CONTROL, cache)
      .body(Body::empty())
      .map_err(|e| ApiError::Internal(e.into()));
  }
  let object = state
    .storage
    .get(&Storage::blob_key(access.org_id, &digest))
    .await
    .map_err(|_| ApiError::NotFound("image"))?;
  let bytes = object.bytes().await.map_err(anyhow::Error::from)?;
  let content_type = if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
    "image/webp"
  } else {
    "image/png"
  };
  Response::builder()
    .header(header::CONTENT_TYPE, content_type)
    .header(header::ETAG, etag)
    .header(header::CACHE_CONTROL, cache)
    .header("x-content-type-options", "nosniff")
    .body(Body::from(bytes))
    .map_err(|e| ApiError::Internal(e.into()))
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
  pub comparisons: Vec<Uuid>,
  pub decision: Decision,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub comment: Option<String>,
  /// The token a previous answer's plan carried, when an API key decides
  /// many at once or an agent decides any.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub confirmation: Option<String>,
}

/// Who is deciding, as the baseline and the comparison record it.
async fn reviewer(state: &AppState, access: &OrgAccess) -> ApiResult<Reviewer> {
  let name = sqlx::query_scalar!(
    r#"SELECT coalesce((SELECT coalesce(u.name, u.email) FROM users u WHERE u.id = $1),
                       (SELECT k.name FROM api_keys k WHERE k.id = $2)) AS name"#,
    access.actor.user_id(),
    access.actor.key_id(),
  )
  .fetch_one(&state.db)
  .await?
  .unwrap_or_else(|| "API key".to_owned());
  let name = match &access.actor {
    Actor::Agent { client, .. } => format!("{name} (through {client})"),
    _ => name,
  };
  Ok(Reviewer {
    user: access.actor.user_id(),
    name,
    via: access.actor.auth_method(access.client.mcp.is_some()),
  })
}

/// Whether this caller confirms a decision on `count` comparisons first.
fn holds(access: &OrgAccess, count: usize) -> bool {
  match &access.actor {
    Actor::Agent { .. } => true,
    Actor::ApiKey { .. } => access.client.mcp.is_some() || count > WIDE_REVIEW,
    Actor::User { .. } => false,
  }
}

/// Holds an agent's decision, or an API key's on many comparisons, until
/// the same request comes back with the token its plan carried.
fn confirm_review(
  state: &AppState,
  access: &OrgAccess,
  items: &[engine::Reviewable],
  request: &ReviewRequest,
  ids: &[Uuid],
  comment: Option<&str>,
) -> ApiResult<()> {
  let verb = match request.decision {
    Decision::Approve => "Approves",
    Decision::Reject => "Rejects",
  };
  let summary = format!(
    "{verb} {} screenshot comparison{}{}.",
    items.len(),
    if items.len() == 1 { "" } else { "s" },
    if request.decision == Decision::Approve {
      ", each becoming the baseline for its branch"
    } else {
      ""
    }
  );
  let body = json!({ "comparisons": ids, "decision": request.decision, "comment": comment });
  confirm::require(
    state,
    access,
    "visual.review",
    &body,
    json!({ "decision": request.decision, "comparisons": items }),
    request.confirmation.as_deref(),
    &summary,
  )
}

/// Approves or rejects screenshot comparisons. Approving makes each one's
/// screenshot the baseline for its branch (the newest, when two name one
/// baseline); rejecting keeps the baseline and marks the change as wrong.
/// Other unreviewed comparisons of the same screenshot showing the very
/// same image take the decision too. An agent always confirms first, an API
/// key when it decides more than ten at once: the first answer is `428`
/// with the plan and a token.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/visual/review", tag = "visual", params(("org" = String, Path)),
  request_body = ReviewRequest, responses((status = 200, body = ReviewOutcome), (status = 428)))]
async fn review(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(request): Json<ReviewRequest>,
) -> ApiResult<Json<ReviewOutcome>> {
  let mut ids = request.comparisons.clone();
  ids.sort_unstable();
  ids.dedup();
  if ids.is_empty() || ids.len() > MAX_REVIEW {
    return Err(ApiError::invalid(
      "comparisons",
      format!("between 1 and {MAX_REVIEW} comparisons"),
    ));
  }
  let comment = request
    .comment
    .as_deref()
    .map(str::trim)
    .filter(|c| !c.is_empty())
    .map(|c| c.chars().take(2000).collect::<String>());
  let reviewer = reviewer(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  let items = engine::reviewable(&mut tx, access.org_id, &ids, access.visible()).await?;
  if items.len() != ids.len() {
    return Err(ApiError::NotFound("comparison"));
  }
  for item in &items {
    access.allow(item.project_id, ProjectAction::VisualReview, "comparison")?;
    if let Some(reason) = engine::refusal(item, request.decision) {
      return Err(ApiError::Unprocessable(reason));
    }
  }
  if holds(&access, items.len()) {
    confirm_review(&state, &access, &items, &request, &ids, comment.as_deref())?;
  }
  let outcome = engine::apply(
    &mut tx,
    &items,
    request.decision,
    &reviewer,
    comment.as_deref(),
    access.org_id,
  )
  .await?;
  let action = match request.decision {
    Decision::Approve => "visual.approved",
    Decision::Reject => "visual.rejected",
  };
  let target = if items.len() == 1 {
    items[0].id.to_string()
  } else {
    format!("{} comparisons", items.len())
  };
  audit::record(
    &mut *tx,
    &access,
    action,
    target,
    json!({
      "comparisons": items.iter().take(100).map(|item| json!({
        "id": item.id, "test": item.title, "name": item.name, "browser": item.browser,
        "platform": item.platform, "branch": item.branch, "status": item.status,
      })).collect::<Vec<_>>(),
      "count": items.len(),
      "baselines": outcome.baselines,
      "comment": comment,
    }),
  )
  .await?;
  let mut runs: Vec<Uuid> = items.iter().filter_map(|item| item.suite_run).collect();
  runs.sort_unstable();
  runs.dedup();
  let mut checks: Vec<Uuid> = items.iter().filter_map(|item| item.check).collect();
  checks.sort_unstable();
  checks.dedup();
  publish(
    &mut *tx,
    access.org_id,
    "visual.updated",
    json!({ "suiteRunIds": runs, "checkIds": checks }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(outcome))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Baseline {
  pub id: Uuid,
  pub test_id: Uuid,
  pub title_path: Vec<String>,
  pub file: String,
  pub name: String,
  pub browser: String,
  pub platform: String,
  pub branch: String,
  pub width: Option<i32>,
  pub height: Option<i32>,
  pub approved_by: Option<String>,
  /// `session`, `api_key`, `oidc`, `mcp` or `system`.
  pub approved_via: String,
  pub approved_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct BaselineFilter {
  /// A project's id or slug.
  pub project: String,
  /// Defaults to the project's default branch.
  pub branch: Option<String>,
}

/// A project the caller reaches, by id or slug.
async fn project_of(state: &AppState, access: &OrgAccess, project: &str) -> ApiResult<Uuid> {
  let id = project.parse::<Uuid>().ok();
  let found = sqlx::query_scalar!(
    "SELECT id FROM projects WHERE org_id = $1 AND (id = $2 OR slug = $3)",
    access.org_id,
    id,
    project,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  access.read_in(found, "project")?;
  Ok(found)
}

/// A project's baselines on one branch.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/visual/baselines", tag = "visual",
  params(("org" = String, Path), BaselineFilter), responses((status = 200, body = Vec<Baseline>)))]
async fn list_baselines(
  State(state): State<AppState>,
  access: OrgAccess,
  Query(filter): Query<BaselineFilter>,
) -> ApiResult<Json<Vec<Baseline>>> {
  let project = project_of(&state, &access, &filter.project).await?;
  let rows = sqlx::query_as!(
    Baseline,
    r#"SELECT b.id, b.test_id, t.title_path, t.file, b.name, b.browser, b.platform, b.branch, b.width, b.height,
              b.approved_by_name AS approved_by, b.approved_via, b.approved_at
       FROM visual_baselines b JOIN tests t ON t.id = b.test_id JOIN projects p ON p.id = b.project_id
       WHERE b.project_id = $1 AND b.branch = coalesce($2, p.visual_branch)
       ORDER BY t.file, t.title_path, b.name, b.browser, b.platform
       LIMIT 5000"#,
    project,
    filter.branch.as_deref().filter(|b| !b.is_empty()),
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(rows))
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
  /// A project's id or slug.
  pub project: String,
  /// The branch whose baselines move onto the project's default branch.
  pub branch: String,
  /// Answer with what would move and change nothing.
  #[serde(default)]
  pub dry_run: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub confirmation: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeOutcome {
  pub branch: String,
  pub into: String,
  /// Baselines added to the default branch.
  pub added: usize,
  /// Baselines that replaced the default branch's.
  pub replaced: usize,
  pub dry_run: bool,
  pub baselines: Vec<MergedBaseline>,
}

/// Moves a branch's baselines onto the project's default branch, replacing
/// those of the same screenshots, and leaves the branch with none. CI calls
/// it once the branch is merged; an agent confirms first.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/visual/baselines/merge", tag = "visual",
  params(("org" = String, Path)), request_body = MergeRequest,
  responses((status = 200, body = MergeOutcome), (status = 428)))]
async fn merge_baselines(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(request): Json<MergeRequest>,
) -> ApiResult<Json<MergeOutcome>> {
  let project = project_of(&state, &access, &request.project).await?;
  access.allow(project, ProjectAction::VisualReview, "project")?;
  let branch = request.branch.trim().to_owned();
  if branch.is_empty() || branch.len() > 255 {
    return Err(ApiError::invalid("branch", "the branch to merge"));
  }
  let mut tx = state.db.begin().await?;
  let settings = engine::settings(&mut tx, project).await?;
  if branch == settings.branch {
    return Err(ApiError::invalid(
      "branch",
      format!("`{branch}` is the default branch, which others merge into"),
    ));
  }
  sqlx::query!("SELECT id FROM projects WHERE id = $1 FOR UPDATE", project)
    .fetch_one(&mut *tx)
    .await?;
  let plan = engine::merge_plan(&mut tx, project, &branch, &settings.branch).await?;
  let replaced = plan.iter().filter(|b| b.replaces).count();
  let outcome = |dry_run: bool, baselines: Vec<MergedBaseline>| MergeOutcome {
    branch: branch.clone(),
    into: settings.branch.clone(),
    added: baselines.len() - replaced,
    replaced,
    dry_run,
    baselines,
  };
  if request.dry_run || plan.is_empty() {
    return Ok(Json(outcome(request.dry_run, plan)));
  }
  if matches!(access.actor, Actor::Agent { .. }) || access.client.mcp.is_some() {
    let body = json!({ "project": project, "branch": branch });
    confirm::require(
      &state,
      &access,
      "visual.merge",
      &body,
      json!({ "into": settings.branch, "baselines": plan }),
      request.confirmation.as_deref(),
      &format!(
        "Moves {} baseline{} from {branch} onto {}, replacing {replaced}.",
        plan.len(),
        if plan.len() == 1 { "" } else { "s" },
        settings.branch
      ),
    )?;
  }
  let reviewer = reviewer(&state, &access).await?;
  engine::merge(&mut tx, project, &branch, &settings.branch, &reviewer).await?;
  audit::record(
    &mut *tx,
    &access,
    "visual.merged",
    project,
    json!({ "branch": branch, "into": settings.branch, "baselines": plan.len(), "replaced": replaced }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    "visual.updated",
    json!({ "projectId": project, "branch": branch }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(outcome(false, plan)))
}

#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{id}/visual", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = VisualSettings)))]
async fn get_settings(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
) -> ApiResult<Json<VisualSettings>> {
  let (_, id) = path;
  access.read_in(id, "project")?;
  let mut conn = state.db.acquire().await?;
  let exists = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2) AS "e!""#,
    id,
    access.org_id
  )
  .fetch_one(&mut *conn)
  .await?;
  if !exists {
    return Err(ApiError::NotFound("project"));
  }
  Ok(Json(engine::settings(&mut conn, id).await?))
}

/// Where a project keeps its baselines, its default branch, and what a
/// screenshot with no baseline does. Switching to managed baselines starts
/// with none: each screenshot is new until approved.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{id}/visual", tag = "projects",
  params(("org" = String, Path), ("id" = Uuid, Path)), request_body = VisualSettings,
  responses((status = 200, body = VisualSettings)))]
async fn put_settings(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, Uuid)>,
  Json(body): Json<VisualSettings>,
) -> ApiResult<Json<VisualSettings>> {
  let (_, id) = path;
  access.allow(id, ProjectAction::ProjectEdit, "project")?;
  let branch = body.branch.trim().to_owned();
  if branch.is_empty() || branch.len() > 255 || branch.contains(char::is_whitespace) {
    return Err(ApiError::invalid("branch", "a branch name such as main"));
  }
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT visual_baselines, visual_branch, visual_missing FROM projects WHERE id = $1 AND org_id = $2 FOR UPDATE",
    id,
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("project"))?;
  sqlx::query!(
    "UPDATE projects SET visual_baselines = $2, visual_branch = $3, visual_missing = $4 WHERE id = $1",
    id,
    body.baselines.as_str(),
    branch,
    body.missing.as_str(),
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "project.visual_updated",
    id,
    json!({
      "before": { "baselines": before.visual_baselines, "branch": before.visual_branch, "missing": before.visual_missing },
      "after": { "baselines": body.baselines.as_str(), "branch": branch, "missing": body.missing.as_str() },
    }),
  )
  .await?;
  publish(&mut *tx, access.org_id, "config.updated", json!({ "projectId": id })).await?;
  tx.commit().await?;
  Ok(Json(VisualSettings {
    baselines: body.baselines,
    branch,
    missing: body.missing,
  }))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::engine::visual::{BaselineStore, MissingBaseline};

  #[test]
  fn statuses_default_to_what_needs_a_look() {
    assert_eq!(statuses(None).unwrap(), ["changed", "new", "missing"]);
    assert_eq!(statuses(Some("passed, new")).unwrap(), ["passed", "new"]);
    assert!(statuses(Some("broken")).is_err());
  }

  #[test]
  fn outstanding_counts_what_still_needs_someone() {
    let summary = VisualSummary {
      unreviewed: 2,
      rejected: 1,
      missing: 1,
      approved: 4,
      ..VisualSummary::default()
    };
    assert_eq!(summary.outstanding(), 4);
  }

  #[test]
  fn settings_read_and_write_their_names() {
    let settings: VisualSettings =
      serde_json::from_value(json!({ "baselines": "managed", "branch": "main", "missing": "fail" })).unwrap();
    assert_eq!(settings.baselines, BaselineStore::Managed);
    assert_eq!(settings.missing, MissingBaseline::Fail);
  }
}
