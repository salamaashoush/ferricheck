//! Visual review: the screenshot comparisons of a suite run or a browser
//! check, their images, approving and rejecting them, a project's baselines
//! and merging a branch's into the default branch.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ferricheck_core::visual::{IgnoreRegion, validate_ignore_regions};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::ProjectAction;
use crate::api::types::Page;
use crate::api::{audit, confirm};
use crate::auth::{Actor, OrgAccess, ProjectAccess};
use crate::engine::visual::{self as engine, Decision, MergedBaseline, ReviewOutcome, Reviewer, VisualSettings};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::events::publish;
use crate::extract::{Json, Path, Query};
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
    .routes(routes!(suite_run_comparisons))
    .routes(routes!(suite_run_image))
    .routes(routes!(review))
    .routes(routes!(list_baselines))
    .routes(routes!(merge_baselines))
    .routes(routes!(get_masks, put_masks))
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

/// Which of a suite run's comparisons to list.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct RunComparisonFilter {
  /// Comma-separated: `passed`, `changed`, `new`, `missing`. Defaults to
  /// everything but `passed`.
  pub status: Option<String>,
  /// `unreviewed`, `approved` or `rejected`.
  pub review: Option<String>,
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
          format!("{status} is not passed, changed, new or missing"),
        ))
      }
    })
    .collect()
}

/// List screenshot comparisons.
///
/// The screenshot comparisons of one suite run, one browser check (newest
/// first) or one monitor run, with counts of all of them.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/visual/comparisons", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), ComparisonFilter), responses((status = 200, body = VisualComparisons)))]
async fn list_comparisons(
  State(state): State<AppState>,
  access: ProjectAccess,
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
       WHERE c.project_id = $1 AND ($2::uuid IS NULL OR c.suite_run_id = $2) AND ($3::uuid IS NULL OR c.check_id = $3)
         AND ($4::uuid IS NULL OR c.run_id = $4) AND c.status = ANY($5) AND ($6::text IS NULL OR c.review = $6)
       ORDER BY c.id DESC LIMIT $7"#,
    access.project_id,
    filter.suite_run,
    filter.check,
    filter.run,
    &statuses,
    filter.review,
    MAX_LIST,
  )
  .fetch_all(&state.db)
  .await?;
  let mut items = load(&state, access.project_id, &ids).await?;
  // A run reads as its tests do, by file and title; a check's history newest first.
  if filter.check.is_none() {
    items.sort_by(|a, b| (&a.file, &a.title_path, &a.name, a.id).cmp(&(&b.file, &b.title_path, &b.name, b.id)));
  }
  let summary = summary(&state, access.project_id, filter.suite_run, filter.check, filter.run).await?;
  let base = format!("/{}/{}", access.slug, access.project_slug);
  let suite = match filter.suite_run {
    Some(run) => {
      sqlx::query_scalar!("SELECT suite_id FROM suite_runs WHERE id = $1", run)
        .fetch_optional(&state.db)
        .await?
    },
    None => None,
  };
  let url = match (filter.suite_run.zip(suite), filter.check) {
    (Some((run, suite)), _) => Some(state.config.link(&format!("{base}/suites/{suite}/runs/{run}/visual"))),
    (None, Some(check)) => Some(state.config.link(&format!("{base}/checks/{check}/visual"))),
    _ => None,
  };
  Ok(Json(VisualComparisons { items, summary, url }))
}

/// Counts of a scope's comparisons in `project`.
pub async fn summary(
  state: &AppState,
  project: Uuid,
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
       WHERE project_id = $1 AND ($2::uuid IS NULL OR suite_run_id = $2) AND ($3::uuid IS NULL OR check_id = $3)
         AND ($4::uuid IS NULL OR run_id = $4)"#,
    project,
    suite_run,
    check,
    run,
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

/// The comparisons `ids` of `project`, in that order.
async fn load(state: &AppState, project: Uuid, ids: &[Uuid]) -> ApiResult<Vec<VisualComparison>> {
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
       WHERE c.project_id = $2
       ORDER BY x.n"#,
    ids,
    project,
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

/// Get a screenshot comparison.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/visual/comparisons/{id}", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path)), responses((status = 200, body = VisualComparison)))]
async fn get_comparison(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
) -> ApiResult<Json<VisualComparison>> {
  let (_, _, id) = path;
  load(&state, access.project_id, &[id])
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("comparison"))
}

/// Get a comparison's image.
///
/// One of a comparison's images: `actual` (the screenshot taken),
/// `expected` (the baseline) or `diff`. Named by content, so it never
/// changes and a browser keeps it.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/visual/comparisons/{id}/images/{kind}", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("kind" = String, Path)),
  responses((status = 200, content_type = "image/png"), (status = 304)))]
async fn comparison_image(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, String)>,
  headers: HeaderMap,
) -> ApiResult<Response> {
  let (_, _, id, kind) = path;
  let row = sqlx::query!(
    "SELECT actual_digest, expected_digest, diff_digest FROM visual_comparisons
     WHERE id = $1 AND project_id = $2",
    id,
    access.project_id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("comparison"))?;
  image(
    &state,
    &access,
    &kind,
    [row.actual_digest, row.expected_digest, row.diff_digest],
    &headers,
  )
  .await
}

/// List a suite run's screenshot comparisons.
///
/// The screenshot comparisons of one suite run, with counts of all of them:
/// what its visual review shows, and what a link shared to the run reads.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/visual", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), RunComparisonFilter),
  responses((status = 200, body = VisualComparisons)))]
async fn suite_run_comparisons(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid)>,
  Query(filter): Query<RunComparisonFilter>,
) -> ApiResult<Json<VisualComparisons>> {
  let (_, _, id) = path;
  suite_run_of(&state, &access, id).await?;
  list_comparisons(
    State(state),
    access,
    Query(ComparisonFilter {
      suite_run: Some(id),
      status: filter.status,
      review: filter.review,
      ..ComparisonFilter::default()
    }),
  )
  .await
}

/// Get a suite run's comparison image.
///
/// One of the images of a comparison the suite run made: `actual`,
/// `expected` (the baseline) or `diff`.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/visual/{comparison}/images/{kind}", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), ("id" = Uuid, Path), ("comparison" = Uuid, Path), ("kind" = String, Path)),
  responses((status = 200, content_type = "image/png"), (status = 304)))]
async fn suite_run_image(
  State(state): State<AppState>,
  access: ProjectAccess,
  Path(path): Path<(String, String, Uuid, Uuid, String)>,
  headers: HeaderMap,
) -> ApiResult<Response> {
  let (_, _, id, comparison, kind) = path;
  let row = sqlx::query!(
    "SELECT actual_digest, expected_digest, diff_digest FROM visual_comparisons
     WHERE id = $1 AND project_id = $2 AND suite_run_id = $3",
    comparison,
    access.project_id,
    id,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("comparison"))?;
  image(
    &state,
    &access,
    &kind,
    [row.actual_digest, row.expected_digest, row.diff_digest],
    &headers,
  )
  .await
}

/// The suite run `id` of the project, or not found.
async fn suite_run_of(state: &AppState, access: &ProjectAccess, id: Uuid) -> ApiResult<()> {
  let found = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM suite_runs WHERE id = $1 AND project_id = $2) AS "found!""#,
    id,
    access.project_id,
  )
  .fetch_one(&state.db)
  .await?;
  if found {
    Ok(())
  } else {
    Err(ApiError::NotFound("suite run"))
  }
}

/// Serves the comparison image `kind` names, of the digests of its actual,
/// expected and diff images.
async fn image(
  state: &AppState,
  access: &ProjectAccess,
  kind: &str,
  [actual, expected, diff]: [Option<String>; 3],
  headers: &HeaderMap,
) -> ApiResult<Response> {
  let digest = match kind {
    "actual" => actual,
    "expected" => expected,
    "diff" => diff,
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
    .header(header::CONTENT_SECURITY_POLICY, crate::api::UNTRUSTED_CONTENT)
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
fn holds(access: &ProjectAccess, count: usize) -> bool {
  match &access.actor {
    Actor::Agent { .. } => true,
    Actor::ApiKey { .. } => access.client.mcp.is_some() || count > WIDE_REVIEW,
    Actor::User { .. } | Actor::Share { .. } => false,
  }
}

/// Holds an agent's decision, or an API key's on many comparisons, until
/// the same request comes back with the token its plan carried.
fn confirm_review(
  state: &AppState,
  access: &ProjectAccess,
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

/// Review screenshots.
///
/// Approves or rejects screenshot comparisons. Approving makes each one's
/// screenshot the baseline for its branch (the newest, when two name one
/// baseline); rejecting keeps the baseline and marks the change as wrong.
/// Other unreviewed comparisons of the same screenshot showing the very
/// same image take the decision too. An agent always confirms first, an API
/// key when it decides more than ten at once: the first answer is `428`
/// with the plan and a token.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/visual/review", tag = "visual", params(("org" = String, Path), ("project" = String, Path)),
  request_body = ReviewRequest, responses((status = 200, body = ReviewOutcome), (status = 428)))]
async fn review(
  State(state): State<AppState>,
  access: ProjectAccess,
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
  access.allow(ProjectAction::VisualReview)?;
  let reviewer = reviewer(&state, &access).await?;
  let mut tx = state.db.begin().await?;
  let items = engine::reviewable(&mut tx, access.project_id, &ids).await?;
  if items.len() != ids.len() {
    return Err(ApiError::NotFound("comparison"));
  }
  for item in &items {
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
    Some(access.project_id),
    EventKind::VisualUpdated,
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
  /// Defaults to the project's default branch.
  pub branch: Option<String>,
}

/// List baselines.
///
/// A project's baselines on one branch.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/visual/baselines", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), BaselineFilter), responses((status = 200, body = Page<Baseline>)))]
async fn list_baselines(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(filter): Query<BaselineFilter>,
) -> ApiResult<Json<Page<Baseline>>> {
  let project = access.project_id;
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
  Ok(Json(Page::all(rows)))
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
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

/// Merge a branch's baselines.
///
/// Moves a branch's baselines onto the project's default branch, replacing
/// those of the same screenshots, and leaves the branch with none. CI calls
/// it once the branch is merged; an agent confirms first.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/projects/{project}/visual/merge", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path)), request_body = MergeRequest,
  responses((status = 200, body = MergeOutcome), (status = 428)))]
async fn merge_baselines(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<MergeRequest>,
) -> ApiResult<Json<MergeOutcome>> {
  access.allow(ProjectAction::VisualReview)?;
  let project = access.project_id;
  let branch = request.branch.trim().to_owned();
  if branch.is_empty() || branch.len() > 255 {
    return Err(ApiError::invalid("branch", "the branch to merge"));
  }
  let mut tx = state.db.begin().await?;
  let settings = engine::settings(&mut tx, project).await?;
  if branch == settings.branch {
    return Err(ApiError::invalid(
      "branch",
      format!("{branch} is the default branch, which others merge into"),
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
    Some(project),
    EventKind::VisualUpdated,
    json!({ "branch": branch }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(outcome(false, plan)))
}

/// Get visual comparison settings.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/visual/settings", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path)), responses((status = 200, body = VisualSettings)))]
async fn get_settings(State(state): State<AppState>, access: ProjectAccess) -> ApiResult<Json<VisualSettings>> {
  let mut conn = state.db.acquire().await?;
  Ok(Json(engine::settings(&mut conn, access.project_id).await?))
}

/// Replace visual comparison settings.
///
/// Where a project keeps its baselines, its default branch, and what a
/// screenshot with no baseline does. Switching to managed baselines starts
/// with none: each screenshot is new until approved.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/visual/settings", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path)), request_body = VisualSettings,
  responses((status = 200, body = VisualSettings)))]
async fn put_settings(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(body): Json<VisualSettings>,
) -> ApiResult<Json<VisualSettings>> {
  access.allow(ProjectAction::ProjectEdit)?;
  let id = access.project_id;
  let branch = body.branch.trim().to_owned();
  if branch.is_empty() || branch.len() > 255 || branch.contains(char::is_whitespace) {
    return Err(ApiError::invalid("branch", "a branch name such as main"));
  }
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT visual_baselines, visual_branch, visual_missing FROM projects WHERE id = $1 FOR UPDATE",
    id,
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
  publish(
    &mut *tx,
    access.org_id,
    Some(id),
    EventKind::ProjectUpdated,
    json!({ "change": "visual" }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(VisualSettings {
    baselines: body.baselines,
    branch,
    missing: body.missing,
  }))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct VisualMaskQuery {
  pub test_id: Uuid,
  pub name: String,
  pub browser: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveVisualMasksRequest {
  pub test_id: Uuid,
  pub name: String,
  pub browser: String,
  pub regions: Vec<IgnoreRegion>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VisualMasks {
  pub test_id: Uuid,
  pub name: String,
  pub browser: String,
  pub regions: Vec<IgnoreRegion>,
  pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, sqlx::FromRow)]
struct VisualMasksRow {
  regions: serde_json::Value,
  updated_at: DateTime<Utc>,
}

fn validate_mask_key(name: &str, browser: &str) -> ApiResult<(String, String)> {
  let name = name.trim().to_owned();
  if name.is_empty() || name.len() > 255 {
    return Err(ApiError::invalid("name", "snapshot name must be 1 to 255 characters"));
  }
  let browser = browser.trim().to_owned();
  if browser.is_empty() || browser.len() > 64 {
    return Err(ApiError::invalid("browser", "browser name must be 1 to 64 characters"));
  }
  Ok((name, browser))
}

fn validate_save_masks(mut request: SaveVisualMasksRequest) -> ApiResult<SaveVisualMasksRequest> {
  let (name, browser) = validate_mask_key(&request.name, &request.browser)?;
  request.name = name;
  request.browser = browser;
  validate_ignore_regions(&mut request.regions).map_err(|(field, message)| ApiError::invalid(field, message))?;
  Ok(request)
}

/// Get visual ignore masks
///
/// Returns saved pixel ignore regions for one test screenshot and browser.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/projects/{project}/visual/masks", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path), VisualMaskQuery),
  responses((status = 200, body = VisualMasks)))]
async fn get_masks(
  State(state): State<AppState>,
  access: ProjectAccess,
  Query(query): Query<VisualMaskQuery>,
) -> ApiResult<Json<VisualMasks>> {
  let (name, browser) = validate_mask_key(&query.name, &query.browser)?;
  // Runtime query with bind parameters for the newly migrated `visual_masks` table so SQLX_OFFLINE stays valid.
  let row: Option<VisualMasksRow> = sqlx::query_as(
    "SELECT regions, updated_at FROM visual_masks
     WHERE project_id = $1 AND test_id = $2 AND name = $3 AND browser = $4",
  )
  .bind(access.project_id)
  .bind(query.test_id)
  .bind(&name)
  .bind(&browser)
  .fetch_optional(&state.db)
  .await?;
  let (regions, updated_at) = match row {
    Some(row) => (
      serde_json::from_value::<Vec<IgnoreRegion>>(row.regions).unwrap_or_default(),
      Some(row.updated_at),
    ),
    None => (Vec::new(), None),
  };
  Ok(Json(VisualMasks {
    test_id: query.test_id,
    name,
    browser,
    regions,
    updated_at,
  }))
}

/// Save visual ignore masks
///
/// Replaces the saved pixel ignore regions for one test screenshot and browser.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/projects/{project}/visual/masks", tag = "visual",
  params(("org" = String, Path), ("project" = String, Path)),
  request_body = SaveVisualMasksRequest,
  responses((status = 200, body = VisualMasks)))]
async fn put_masks(
  State(state): State<AppState>,
  access: ProjectAccess,
  Json(request): Json<SaveVisualMasksRequest>,
) -> ApiResult<Json<VisualMasks>> {
  access.allow(ProjectAction::VisualReview)?;
  let request = validate_save_masks(request)?;
  let mut tx = state.db.begin().await?;
  // Runtime query with bind parameters checking test membership in the project.
  let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tests WHERE id = $1 AND project_id = $2)")
    .bind(request.test_id)
    .bind(access.project_id)
    .fetch_one(&mut *tx)
    .await?;
  if !exists {
    return Err(ApiError::NotFound("test"));
  }
  let regions_json = serde_json::to_value(&request.regions).map_err(anyhow::Error::from)?;
  // Runtime query with bind parameters for the newly migrated `visual_masks` table so SQLX_OFFLINE stays valid.
  let updated_at: DateTime<Utc> = sqlx::query_scalar(
    "INSERT INTO visual_masks (org_id, project_id, test_id, name, browser, regions, updated_by, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, now())
     ON CONFLICT (project_id, test_id, name, browser)
     DO UPDATE SET regions = EXCLUDED.regions, updated_by = EXCLUDED.updated_by, updated_at = now()
     RETURNING updated_at",
  )
  .bind(access.org_id)
  .bind(access.project_id)
  .bind(request.test_id)
  .bind(&request.name)
  .bind(&request.browser)
  .bind(regions_json)
  .bind(access.actor.user_id())
  .fetch_one(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "visual.masks_updated",
    request.test_id,
    json!({
      "testId": request.test_id,
      "name": request.name,
      "browser": request.browser,
      "count": request.regions.len(),
    }),
  )
  .await?;
  publish(
    &mut *tx,
    access.org_id,
    Some(access.project_id),
    EventKind::VisualUpdated,
    json!({
      "testId": request.test_id,
      "name": request.name,
      "browser": request.browser,
    }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(VisualMasks {
    test_id: request.test_id,
    name: request.name,
    browser: request.browser,
    regions: request.regions,
    updated_at: Some(updated_at),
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

  #[test]
  fn save_masks_validates_key_and_regions() {
    let valid = SaveVisualMasksRequest {
      test_id: Uuid::nil(),
      name: "  hero.png  ".to_owned(),
      browser: " chromium ".to_owned(),
      regions: vec![IgnoreRegion {
        x: 5,
        y: 10,
        width: 120,
        height: 40,
        reason: Some("  clock  ".to_owned()),
      }],
    };
    let checked = validate_save_masks(valid).unwrap();
    assert_eq!(checked.name, "hero.png");
    assert_eq!(checked.browser, "chromium");
    assert_eq!(checked.regions[0].reason.as_deref(), Some("clock"));

    let empty_name = SaveVisualMasksRequest {
      test_id: Uuid::nil(),
      name: "   ".to_owned(),
      browser: "chromium".to_owned(),
      regions: vec![],
    };
    assert!(validate_save_masks(empty_name).is_err());

    let bad_region = SaveVisualMasksRequest {
      test_id: Uuid::nil(),
      name: "hero.png".to_owned(),
      browser: "chromium".to_owned(),
      regions: vec![IgnoreRegion {
        x: 0,
        y: 0,
        width: 0,
        height: 20,
        reason: None,
      }],
    };
    assert!(validate_save_masks(bad_region).is_err());

    let too_many = SaveVisualMasksRequest {
      test_id: Uuid::nil(),
      name: "hero.png".to_owned(),
      browser: "chromium".to_owned(),
      regions: vec![
        IgnoreRegion {
          x: 1,
          y: 1,
          width: 10,
          height: 10,
          reason: None,
        };
        ferricheck_core::visual::MAX_IGNORE_REGIONS + 1
      ],
    };
    assert!(validate_save_masks(too_many).is_err());
  }
}
