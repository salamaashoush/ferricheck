//! Visual comparisons and the baselines they are judged against.
//!
//! A worker reports each `toHaveScreenshot` of a finished test attempt with
//! the images already in the organization's blob store; recording it here
//! links the images to the attempt, finds the baseline it was compared with
//! (the run's branch first, then the project's default branch), and marks
//! a change or a new screenshot for review. Approving promotes the
//! screenshot taken to the baseline for its branch; merging moves a
//! branch's baselines onto the default branch.

use std::collections::{BTreeMap, HashSet};

use ferricheck_core::CheckConfig;
use ferricheck_core::suite::{valid_digest, valid_path};
use ferricheck_core::visual::{BaselineFile, SnapshotUpdate, VisualJob, VisualPolicy, VisualRecord, VisualStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

/// Where a project keeps its baselines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BaselineStore {
  /// Committed with the suite, as ferridriver writes them; ferricheck shows
  /// the comparisons and approves nothing.
  Repository,
  /// Kept by ferricheck per branch, and approved in review.
  Managed,
}

impl BaselineStore {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Repository => "repository",
      Self::Managed => "managed",
    }
  }

  fn parse(value: &str) -> Self {
    if value == "managed" {
      Self::Managed
    } else {
      Self::Repository
    }
  }
}

/// What a screenshot without a baseline does to its test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MissingBaseline {
  /// Recorded as new, for someone to approve; the test passes.
  New,
  /// Recorded as new, and the test fails until it is approved.
  Fail,
}

impl MissingBaseline {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::New => "new",
      Self::Fail => "fail",
    }
  }

  fn parse(value: &str) -> Self {
    if value == "fail" { Self::Fail } else { Self::New }
  }
}

/// A project's visual testing settings.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VisualSettings {
  pub baselines: BaselineStore,
  /// The branch every other branch falls back to and merges into.
  pub branch: String,
  pub missing: MissingBaseline,
}

pub async fn settings(conn: &mut PgConnection, project: Uuid) -> sqlx::Result<VisualSettings> {
  let row = sqlx::query!(
    "SELECT visual_baselines, visual_branch, visual_missing FROM projects WHERE id = $1",
    project
  )
  .fetch_one(&mut *conn)
  .await?;
  Ok(VisualSettings {
    baselines: BaselineStore::parse(&row.visual_baselines),
    branch: row.visual_branch,
    missing: MissingBaseline::parse(&row.visual_missing),
  })
}

/// How a job compares its screenshots: a browser check's always against
/// baselines ferricheck keeps (it has no repository), as its policy says;
/// a suite unit's as its project says.
pub async fn job_settings(
  conn: &mut PgConnection,
  config: Option<&CheckConfig>,
  suite_project: Option<Uuid>,
) -> sqlx::Result<Option<VisualJob>> {
  if let Some(CheckConfig::Browser(browser)) = config {
    let update = match browser.visual.policy {
      VisualPolicy::Alert => SnapshotUpdate::Missing,
      VisualPolicy::Record => SnapshotUpdate::Changed,
    };
    return Ok(Some(VisualJob {
      managed: true,
      update: Some(update),
    }));
  }
  let Some(project) = suite_project else {
    return Ok(None);
  };
  let settings = settings(conn, project).await?;
  Ok(Some(match settings.baselines {
    BaselineStore::Repository => VisualJob {
      managed: false,
      update: None,
    },
    BaselineStore::Managed => VisualJob {
      managed: true,
      update: Some(match settings.missing {
        MissingBaseline::New => SnapshotUpdate::Missing,
        MissingBaseline::Fail => SnapshotUpdate::Default,
      }),
    },
  }))
}

/// What a batch of comparisons is recorded against.
#[derive(Debug, Clone)]
pub struct Context {
  pub org: Uuid,
  pub project: Uuid,
  pub suite_run: Option<Uuid>,
  pub run: Option<Uuid>,
  pub check: Option<Uuid>,
  /// The browser the run launched; each test of a check on several
  /// browsers is compared on the browser its project names.
  pub browser: String,
  /// The branch the run's baselines come from.
  pub branch: String,
  pub default_branch: String,
  pub managed: bool,
  /// A new screenshot becomes the baseline at once: nobody reviews a
  /// monitor's first run before its second.
  pub adopt_new: bool,
}

impl Context {
  /// A suite run's: its CI branch, or the project's default without one.
  pub async fn for_suite_run(conn: &mut PgConnection, org: Uuid, run: Uuid) -> sqlx::Result<Self> {
    let row = sqlx::query!(
      "SELECT r.project_id, r.browser, r.branch, p.visual_branch, p.visual_baselines
       FROM suite_runs r JOIN projects p ON p.id = r.project_id WHERE r.id = $1",
      run
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Self {
      org,
      project: row.project_id,
      suite_run: Some(run),
      run: None,
      check: None,
      browser: row.browser,
      branch: row
        .branch
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| row.visual_branch.clone()),
      default_branch: row.visual_branch,
      managed: row.visual_baselines == BaselineStore::Managed.as_str(),
      adopt_new: false,
    })
  }

  /// A browser check's run: the project's default branch, always managed.
  pub async fn for_check(
    conn: &mut PgConnection,
    org: Uuid,
    project: Uuid,
    check: Uuid,
    run: Uuid,
  ) -> sqlx::Result<Self> {
    let row = sqlx::query!(
      r#"SELECT p.visual_branch, coalesce(c.config->>'browser', 'chromium') AS "browser!"
         FROM checks c JOIN projects p ON p.id = c.project_id WHERE c.id = $1"#,
      check
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Self {
      org,
      project,
      suite_run: None,
      run: Some(run),
      check: Some(check),
      browser: row.browser,
      default_branch: row.visual_branch.clone(),
      branch: row.visual_branch,
      managed: true,
      adopt_new: true,
    })
  }
}

/// The comparisons of one recorded test attempt.
pub struct Attempt<'a> {
  pub result: Uuid,
  pub test: Uuid,
  pub records: &'a [VisualRecord],
}

/// One record ready for the insert, keyed as the statement reads it.
fn input_row(attempt: &Attempt<'_>, record: &VisualRecord, managed: bool) -> Value {
  let path = record
    .path
    .as_deref()
    .filter(|path| managed && valid_path(path))
    .map(str::to_owned);
  json!({
    "result": attempt.result,
    "test": attempt.test,
    "name": truncate(&record.name, 300),
    "status": record.status.as_str(),
    "path": path,
    "platform": truncate(&record.platform, 64),
    "failed": record.failed,
    "message": record.message.as_deref().map(|m| truncate(m, 4000)),
    "diff_pixels": record.diff_pixels.and_then(|n| i64::try_from(n).ok()),
    "diff_ratio": record.diff_ratio.filter(|r| r.is_finite()),
    "width": record.width,
    "height": record.height,
    "threshold": record.threshold.filter(|t| t.is_finite()),
    "max_diff_pixels": record.max_diff_pixels.and_then(|n| i64::try_from(n).ok()),
    "max_diff_pixel_ratio": record.max_diff_pixel_ratio.filter(|r| r.is_finite()),
    "actual": record.actual.as_deref().filter(|d| valid_digest(d)),
    "expected": record.expected.as_deref().filter(|d| valid_digest(d)),
    "diff": record.diff.as_deref().filter(|d| valid_digest(d)),
  })
}

fn truncate(text: &str, max: usize) -> String {
  text.chars().take(max).collect()
}

/// Records the comparisons of recorded attempts. One already recorded for
/// its attempt is left as it is. A digest the organization holds no blob
/// for is dropped rather than shown broken. A screenshot whose very image
/// someone already decided on for this branch takes that decision.
pub async fn record(conn: &mut PgConnection, ctx: &Context, attempts: &[Attempt<'_>]) -> sqlx::Result<usize> {
  let rows: Vec<Value> = attempts
    .iter()
    .flat_map(|attempt| {
      attempt
        .records
        .iter()
        .map(move |record| input_row(attempt, record, ctx.managed))
    })
    .collect();
  if rows.is_empty() {
    return Ok(0);
  }
  let inserted = sqlx::query!(
    r#"WITH input AS (
         SELECT * FROM jsonb_to_recordset($1) AS r(result uuid, test uuid, name text, status text, path text,
           platform text, failed boolean, message text, diff_pixels bigint, diff_ratio float8, width int, height int,
           threshold float8, max_diff_pixels bigint, max_diff_pixel_ratio float8, actual text, expected text,
           diff text)
       ), held AS (
         SELECT i.*,
                (SELECT i.actual WHERE EXISTS (SELECT 1 FROM blob_projects
                   WHERE org_id = $2 AND project_id = $3 AND digest = i.actual)) AS a,
                (SELECT i.expected WHERE EXISTS (SELECT 1 FROM blob_projects
                   WHERE org_id = $2 AND project_id = $3 AND digest = i.expected)) AS e,
                (SELECT i.diff WHERE EXISTS (SELECT 1 FROM blob_projects
                   WHERE org_id = $2 AND project_id = $3 AND digest = i.diff)) AS d,
                coalesce((SELECT t.config_project FROM tests t
                          WHERE t.id = i.test AND $5::uuid IS NOT NULL
                            AND t.config_project IN ('chromium', 'firefox', 'webkit')), $7) AS browser
         FROM input i
       )
       INSERT INTO visual_comparisons (org_id, project_id, test_id, test_result_id, suite_run_id, check_id, run_id,
         name, browser, platform, branch, managed, path, status, failed, message, diff_pixels, diff_ratio, width,
         height, threshold, max_diff_pixels, max_diff_pixel_ratio, actual_digest, expected_digest, diff_digest,
         baseline_id, baseline_branch, review, review_via, reviewed_by, reviewed_by_name, reviewed_at,
         review_comment)
       SELECT $2, $3, h.test, h.result, $4, $5, $6, h.name, h.browser, h.platform, $8, $10, h.path, h.status,
              h.failed, h.message, h.diff_pixels, h.diff_ratio, h.width, h.height, h.threshold, h.max_diff_pixels,
              h.max_diff_pixel_ratio, h.a, h.e, h.d, b.id, b.branch,
              CASE WHEN h.status IN ('changed', 'new') AND h.a IS NOT NULL
                   THEN coalesce(p.review, 'unreviewed') END,
              p.review_via, p.reviewed_by, p.reviewed_by_name, p.reviewed_at, p.review_comment
       FROM held h
       LEFT JOIN LATERAL (
         SELECT vb.id, vb.branch FROM visual_baselines vb
         WHERE vb.test_id = h.test AND vb.name = h.name AND vb.browser = h.browser AND vb.platform = h.platform
           AND vb.branch IN ($8, $9)
         ORDER BY vb.branch = $8 DESC LIMIT 1
       ) b ON true
       LEFT JOIN LATERAL (
         SELECT pc.review, pc.review_via, pc.reviewed_by, pc.reviewed_by_name, pc.reviewed_at, pc.review_comment
         FROM visual_comparisons pc
         WHERE pc.test_id = h.test AND pc.name = h.name AND pc.browser = h.browser AND pc.platform = h.platform
           AND pc.branch = $8 AND pc.status <> 'passed' AND h.a IS NOT NULL AND pc.actual_digest = h.a
           AND pc.review IN ('approved', 'rejected')
         ORDER BY pc.id DESC LIMIT 1
       ) p ON true
       ON CONFLICT (test_result_id, name) DO NOTHING
       RETURNING id, test_id, name, browser, platform, path, status, actual_digest, width, height, review"#,
    Value::Array(rows),
    ctx.org,
    ctx.project,
    ctx.suite_run,
    ctx.check,
    ctx.run,
    ctx.browser,
    ctx.branch,
    ctx.default_branch,
    ctx.managed,
  )
  .fetch_all(&mut *conn)
  .await?;
  if ctx.adopt_new {
    for row in &inserted {
      let (Some(path), Some(digest)) = (&row.path, &row.actual_digest) else {
        continue;
      };
      if row.status != VisualStatus::New.as_str() || row.review.as_deref() != Some("unreviewed") {
        continue;
      }
      let adoption = Adoption {
        comparison: row.id,
        test: row.test_id,
        name: &row.name,
        browser: &row.browser,
        platform: &row.platform,
        path,
        digest,
        width: row.width,
        height: row.height,
      };
      adopt(conn, ctx, &adoption).await?;
    }
  }
  Ok(inserted.len())
}

/// A new screenshot of a monitor, to become its baseline.
struct Adoption<'a> {
  comparison: Uuid,
  test: Uuid,
  name: &'a str,
  browser: &'a str,
  platform: &'a str,
  path: &'a str,
  digest: &'a str,
  width: Option<i32>,
  height: Option<i32>,
}

/// Makes a monitor's first screenshot its baseline, unless another
/// location's run got there first.
async fn adopt(conn: &mut PgConnection, ctx: &Context, new: &Adoption<'_>) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO visual_baselines (org_id, project_id, test_id, name, browser, platform, branch, path, digest, width,
                                   height, comparison_id, approved_by_name, approved_via)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'ferricheck', 'system')
     ON CONFLICT (test_id, name, browser, platform, branch) DO NOTHING",
    ctx.org,
    ctx.project,
    new.test,
    new.name,
    new.browser,
    new.platform,
    ctx.default_branch,
    new.path,
    new.digest,
    new.width,
    new.height,
    new.comparison,
  )
  .execute(&mut *conn)
  .await?;
  sqlx::query!(
    "UPDATE visual_comparisons
     SET review = 'approved', review_via = 'system', reviewed_by_name = 'ferricheck', reviewed_at = now(),
         review_comment = 'Adopted as the first baseline'
     WHERE id = $1",
    new.comparison
  )
  .execute(&mut *conn)
  .await?;
  Ok(())
}

/// The baselines a job puts in place for `tests`: for each screenshot, the
/// one on `branch`, else the one on `default_branch`. A check's test whose
/// project names a browser takes that browser's.
pub async fn baselines(
  conn: &mut PgConnection,
  tests: &[Uuid],
  browser: &str,
  platform: &str,
  branch: &str,
  default_branch: &str,
) -> sqlx::Result<Vec<BaselineFile>> {
  let rows = sqlx::query!(
    r#"SELECT DISTINCT ON (b.test_id, b.name) t.stable_id, b.name, b.path, b.digest, bl.size
       FROM visual_baselines b
       JOIN tests t ON t.id = b.test_id
       JOIN blobs bl ON bl.org_id = b.org_id AND bl.digest = b.digest
       WHERE b.test_id = ANY($1) AND b.platform = $3 AND b.branch IN ($4, $5)
         AND b.browser = CASE WHEN t.check_id IS NOT NULL AND t.config_project IN ('chromium', 'firefox', 'webkit')
                              THEN t.config_project ELSE $2 END
       ORDER BY b.test_id, b.name, b.branch = $4 DESC"#,
    tests,
    browser,
    platform,
    branch,
    default_branch,
  )
  .fetch_all(&mut *conn)
  .await?;
  let mut seen = HashSet::new();
  Ok(
    rows
      .into_iter()
      .filter(|row| seen.insert(row.path.clone()))
      .map(|row| BaselineFile {
        stable_id: row.stable_id,
        name: row.name,
        path: row.path,
        digest: row.digest,
        size: u64::try_from(row.size).unwrap_or(0),
      })
      .collect(),
  )
}

/// Who decided, as the baseline and the comparison record it.
#[derive(Debug, Clone)]
pub struct Reviewer {
  pub user: Option<Uuid>,
  pub name: String,
  /// `session`, `api_key`, `oidc`, `mcp` or `system`.
  pub via: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
  Approve,
  Reject,
}

impl Decision {
  #[must_use]
  pub const fn review(self) -> &'static str {
    match self {
      Self::Approve => "approved",
      Self::Reject => "rejected",
    }
  }
}

/// A comparison a decision applies to, as review reads it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reviewable {
  pub id: Uuid,
  pub project_id: Uuid,
  pub test_id: Uuid,
  pub title: String,
  pub name: String,
  pub browser: String,
  pub platform: String,
  pub branch: String,
  pub status: String,
  pub review: Option<String>,
  #[serde(skip)]
  pub managed: bool,
  #[serde(skip)]
  pub path: Option<String>,
  #[serde(skip)]
  pub actual: Option<String>,
  #[serde(skip)]
  pub width: Option<i32>,
  #[serde(skip)]
  pub height: Option<i32>,
  #[serde(skip)]
  pub suite_run: Option<Uuid>,
  #[serde(skip)]
  pub check: Option<Uuid>,
}

/// The comparisons `ids` of the organization in `projects` (all when
/// `None`), locked until the caller's transaction ends.
pub async fn reviewable(conn: &mut PgConnection, project: Uuid, ids: &[Uuid]) -> sqlx::Result<Vec<Reviewable>> {
  sqlx::query_as!(
    Reviewable,
    r#"SELECT c.id, c.project_id, c.test_id, array_to_string(t.title_path[2:], ' › ') AS "title!", c.name,
              c.browser, c.platform, c.branch, c.status, c.review, c.managed, c.path, c.actual_digest AS actual,
              c.width, c.height, c.suite_run_id AS suite_run, c.check_id AS "check"
       FROM visual_comparisons c JOIN tests t ON t.id = c.test_id
       WHERE c.project_id = $1 AND c.id = ANY($2)
       ORDER BY c.id
       FOR UPDATE OF c"#,
    project,
    ids,
  )
  .fetch_all(&mut *conn)
  .await
}

/// Why a comparison cannot take `decision`, if it cannot.
#[must_use]
pub fn refusal(item: &Reviewable, decision: Decision) -> Option<String> {
  if !matches!(item.status.as_str(), "changed" | "new") || item.actual.is_none() {
    return Some(format!(
      "{} › {} has no screenshot to decide on (it {})",
      item.title, item.name, item.status
    ));
  }
  if decision == Decision::Approve && (!item.managed || item.path.is_none()) {
    return Some(format!(
      "{} › {}: this project keeps its baselines in its repository; update them there with \
       ferridriver test --update-snapshots and commit them",
      item.title, item.name
    ));
  }
  None
}

/// What a review changed.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOutcome {
  pub approved: usize,
  pub rejected: usize,
  /// Baselines written by approving.
  pub baselines: usize,
  /// Other comparisons of the same screenshot that took the same decision.
  pub followers: usize,
}

/// Applies `decision` to `items`, already checked and locked. Approving
/// writes each screenshot's image as the baseline for its branch: when two
/// comparisons name one baseline, the newest wins. Other unreviewed
/// comparisons of the same screenshot showing the very same image take the
/// decision too, so a retry or a second run of one commit needs no second
/// click.
pub async fn apply(
  conn: &mut PgConnection,
  items: &[Reviewable],
  decision: Decision,
  reviewer: &Reviewer,
  comment: Option<&str>,
  org: Uuid,
) -> sqlx::Result<ReviewOutcome> {
  let mut outcome = ReviewOutcome::default();
  let ids: Vec<Uuid> = items.iter().map(|item| item.id).collect();
  sqlx::query!(
    "UPDATE visual_comparisons
     SET review = $2, review_via = $3, reviewed_by = $4, reviewed_by_name = $5, reviewed_at = now(),
         review_comment = $6
     WHERE id = ANY($1)",
    &ids,
    decision.review(),
    reviewer.via,
    reviewer.user,
    reviewer.name,
    comment,
  )
  .execute(&mut *conn)
  .await?;
  match decision {
    Decision::Approve => outcome.approved = items.len(),
    Decision::Reject => outcome.rejected = items.len(),
  }
  let mut newest: BTreeMap<(Uuid, &str, &str, &str, &str), &Reviewable> = BTreeMap::new();
  for item in items {
    newest.insert(
      (
        item.test_id,
        item.name.as_str(),
        item.browser.as_str(),
        item.platform.as_str(),
        item.branch.as_str(),
      ),
      item,
    );
  }
  for item in newest.values() {
    if decision == Decision::Approve
      && let (Some(path), Some(digest)) = (&item.path, &item.actual)
    {
      sqlx::query!(
        "INSERT INTO visual_baselines (org_id, project_id, test_id, name, browser, platform, branch, path, digest,
                                       width, height, comparison_id, approved_by, approved_by_name, approved_via)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
         ON CONFLICT (test_id, name, browser, platform, branch) DO UPDATE
           SET path = EXCLUDED.path, digest = EXCLUDED.digest, width = EXCLUDED.width, height = EXCLUDED.height,
               comparison_id = EXCLUDED.comparison_id, approved_by = EXCLUDED.approved_by,
               approved_by_name = EXCLUDED.approved_by_name, approved_via = EXCLUDED.approved_via,
               approved_at = now()",
        org,
        item.project_id,
        item.test_id,
        item.name,
        item.browser,
        item.platform,
        item.branch,
        path,
        digest,
        item.width,
        item.height,
        item.id,
        reviewer.user,
        reviewer.name,
        reviewer.via,
      )
      .execute(&mut *conn)
      .await?;
      outcome.baselines += 1;
    }
    if let Some(digest) = &item.actual {
      let followed = sqlx::query!(
        "UPDATE visual_comparisons
         SET review = $7, review_via = $8, reviewed_by = $9, reviewed_by_name = $10, reviewed_at = now(),
             review_comment = $11
         WHERE test_id = $1 AND name = $2 AND browser = $3 AND platform = $4 AND branch = $5 AND status <> 'passed'
           AND actual_digest = $6 AND review = 'unreviewed'",
        item.test_id,
        item.name,
        item.browser,
        item.platform,
        item.branch,
        digest,
        decision.review(),
        reviewer.via,
        reviewer.user,
        reviewer.name,
        comment,
      )
      .execute(&mut *conn)
      .await?;
      outcome.followers += usize::try_from(followed.rows_affected()).unwrap_or(0);
    }
  }
  Ok(outcome)
}

/// A baseline a merge would move.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergedBaseline {
  pub test_id: Uuid,
  pub title: String,
  pub name: String,
  pub browser: String,
  pub platform: String,
  /// It replaces a baseline the default branch had.
  pub replaces: bool,
}

/// What merging `branch` into the project's default branch moves: every
/// baseline of the branch, each replacing the default branch's for the
/// same screenshot or added beside them.
pub async fn merge_plan(
  conn: &mut PgConnection,
  project: Uuid,
  branch: &str,
  into: &str,
) -> sqlx::Result<Vec<MergedBaseline>> {
  sqlx::query_as!(
    MergedBaseline,
    r#"SELECT b.test_id, array_to_string(t.title_path[2:], ' › ') AS "title!", b.name, b.browser, b.platform,
              EXISTS (SELECT 1 FROM visual_baselines d
                      WHERE d.test_id = b.test_id AND d.name = b.name AND d.browser = b.browser
                        AND d.platform = b.platform AND d.branch = $3) AS "replaces!"
       FROM visual_baselines b JOIN tests t ON t.id = b.test_id
       WHERE b.project_id = $1 AND b.branch = $2
       ORDER BY t.file, b.test_id, b.name, b.browser, b.platform"#,
    project,
    branch,
    into,
  )
  .fetch_all(&mut *conn)
  .await
}

/// Moves `branch`'s baselines onto `into`, replacing any for the same
/// screenshot, and returns how many moved. The branch is left with none.
pub async fn merge(
  conn: &mut PgConnection,
  project: Uuid,
  branch: &str,
  into: &str,
  reviewer: &Reviewer,
) -> sqlx::Result<u64> {
  let moved = sqlx::query!(
    "INSERT INTO visual_baselines (org_id, project_id, test_id, name, browser, platform, branch, path, digest, width,
                                   height, comparison_id, approved_by, approved_by_name, approved_via)
     SELECT org_id, project_id, test_id, name, browser, platform, $3, path, digest, width, height, comparison_id,
            $4, $5, $6
     FROM visual_baselines WHERE project_id = $1 AND branch = $2
     ON CONFLICT (test_id, name, browser, platform, branch) DO UPDATE
       SET path = EXCLUDED.path, digest = EXCLUDED.digest, width = EXCLUDED.width, height = EXCLUDED.height,
           comparison_id = EXCLUDED.comparison_id, approved_by = EXCLUDED.approved_by,
           approved_by_name = EXCLUDED.approved_by_name, approved_via = EXCLUDED.approved_via, approved_at = now()",
    project,
    branch,
    into,
    reviewer.user,
    reviewer.name,
    reviewer.via,
  )
  .execute(&mut *conn)
  .await?
  .rows_affected();
  sqlx::query!(
    "DELETE FROM visual_baselines WHERE project_id = $1 AND branch = $2",
    project,
    branch
  )
  .execute(&mut *conn)
  .await?;
  Ok(moved)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn item(status: &str, managed: bool, actual: bool) -> Reviewable {
    Reviewable {
      id: Uuid::nil(),
      project_id: Uuid::nil(),
      test_id: Uuid::nil(),
      title: "home › hero".into(),
      name: "hero.png".into(),
      browser: "chromium".into(),
      platform: "linux-x64".into(),
      branch: "main".into(),
      status: status.into(),
      review: Some("unreviewed".into()),
      managed,
      path: managed.then(|| "home.spec.ts/hero.png".into()),
      actual: actual.then(|| "a".repeat(64)),
      width: None,
      height: None,
      suite_run: None,
      check: None,
    }
  }

  #[test]
  fn only_changes_with_an_image_take_a_decision() {
    assert!(refusal(&item("changed", true, true), Decision::Approve).is_none());
    assert!(refusal(&item("new", true, true), Decision::Reject).is_none());
    assert!(refusal(&item("passed", true, false), Decision::Reject).is_some());
    assert!(refusal(&item("new", true, false), Decision::Approve).is_some());
    let repository = refusal(&item("changed", false, true), Decision::Approve).unwrap();
    assert!(repository.contains("repository"), "{repository}");
    assert!(refusal(&item("changed", false, true), Decision::Reject).is_none());
  }

  #[test]
  fn settings_read_unknown_values_as_the_defaults() {
    assert_eq!(BaselineStore::parse("managed"), BaselineStore::Managed);
    assert_eq!(BaselineStore::parse("other"), BaselineStore::Repository);
    assert_eq!(MissingBaseline::parse("fail"), MissingBaseline::Fail);
    assert_eq!(MissingBaseline::parse(""), MissingBaseline::New);
  }
}
