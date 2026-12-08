//! Turning one result into everything that follows from it, in one
//! transaction: the run row, the hourly rollup, the check's state, the
//! incident it opens or resolves, and the notifications that go out.

use chrono::{DateTime, Utc};
use ferricheck_core::protocol::{Artifact, ArtifactKind, RunReport};
use ferricheck_core::stats;
use ferricheck_core::text::prefix;
use ferricheck_core::{ErrorCause, RunPolicy, RunStatus, Trigger};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::engine::results;
use crate::events::EventKind;
use crate::events::{event_payload, publish, wake_location, wake_locations};
use crate::notify::alerts;
use crate::notify::channels::WebhookEvent;
use crate::state::AppState;

pub const CONTROL_PLANE_LOCATION: Uuid = Uuid::from_u128(1);

/// What recording a result led to. A nil `run_id` means nothing was
/// recorded: the check was deleted, or `superseded`.
#[derive(Debug)]
pub struct Outcome {
  pub run_id: Uuid,
  pub opened_incident: Option<Uuid>,
  pub resolved_incident: Option<Uuid>,
  /// The job had been settled already, by an earlier delivery of the same
  /// report or by a sweep, so this result changed nothing.
  pub superseded: bool,
  /// The check was muted or in maintenance: its failures tell nobody, and
  /// nobody asks the model about them.
  pub silenced: bool,
  counted: Option<Counted>,
}

#[derive(Debug, Clone, Copy)]
enum Counted {
  PlatformError,
  Judged(RunStatus),
}

impl Outcome {
  fn nothing(superseded: bool) -> Self {
    Self {
      run_id: Uuid::nil(),
      opened_incident: None,
      resolved_incident: None,
      superseded,
      silenced: false,
      counted: None,
    }
  }

  /// Counts the run once its transaction has committed.
  pub fn count(&self) {
    match self.counted {
      Some(Counted::PlatformError) => metrics::counter!("ferricheck_platform_errors_total").increment(1),
      Some(Counted::Judged(status)) => {
        metrics::counter!("ferricheck_runs_total", "status" => status.as_str()).increment(1);
      },
      None => {},
    }
  }
}

/// The job a result settles, and how the recorder knows it is the one to
/// settle it: whichever transaction moves the job out of its live states
/// records its run, and any other finds it settled and records nothing.
#[derive(Debug)]
pub struct RunJob {
  pub id: Uuid,
  pub holder: JobHolder,
}

#[derive(Debug)]
pub enum JobHolder {
  /// A runner's report, under the hash of the job token its lease was
  /// given with.
  Token(Vec<u8>),
  /// The platform settling a job no runner will report: it records unless
  /// the job has left its live states already.
  Platform,
}

#[derive(Debug)]
pub struct RunInput {
  pub org_id: Uuid,
  pub check_id: Uuid,
  pub location_id: Uuid,
  /// The runner that ran it, whose name and builds the run keeps.
  pub runner_id: Option<Uuid>,
  pub job: Option<RunJob>,
  pub trigger: Trigger,
  /// Which of the check's own attempts this is; retries count up from 0.
  pub attempt: u16,
  /// How many times the platform handed this attempt to a runner that
  /// started it. A lost runner or a job that could not be prepared hands
  /// the same attempt out again rather than spending a retry.
  pub delivery: u16,
  /// The run this attempt retried.
  pub retry_of: Option<Uuid>,
  /// The location this attempt counts for, when it is a retry that ran at
  /// another one.
  pub judged_location_id: Option<Uuid>,
  pub report: RunReport,
}

impl RunInput {
  /// Where the result counts: the check's state, quorum and incident
  /// follow this location, while the run row and the latency rollup keep
  /// the one it ran at.
  #[must_use]
  pub fn judged_location(&self) -> Uuid {
    self.judged_location_id.unwrap_or(self.location_id)
  }

  fn job_id(&self) -> Option<Uuid> {
    self.job.as_ref().map(|job| job.id)
  }
}

#[derive(Clone, Copy)]
struct OtlpExport {
  metrics: bool,
  step_spans: bool,
}

struct CheckFacts {
  name: String,
  kind: String,
  project_id: Uuid,
  retries: i16,
  degraded_ms: Option<i32>,
  failure_threshold: i16,
  recovery_threshold: i16,
  retry_delay_seconds: i32,
  retry_backoff: String,
  retry_elsewhere: bool,
  location_quorum: i16,
  muted_until: Option<DateTime<Utc>>,
  version: i32,
  severity: String,
  plan: String,
  org_slug: String,
  project: String,
  project_slug: String,
  otlp: Option<OtlpExport>,
  artifact_retention_days: Option<i32>,
  video_retention_days: Option<i32>,
  run_id: Uuid,
}

/// Per-run context fetched alongside [`CheckFacts`] in the same query.
#[derive(Clone, Copy)]
struct RunContext {
  in_maintenance: bool,
  previous_failed: bool,
}

/// Fields common to inserting a run row and its outbox event.
struct RunWrite<'a> {
  run_id: Uuid,
  status: RunStatus,
  duration: i32,
  check_version: i32,
  in_maintenance: bool,
  flaky: bool,
  outbox_payload: &'a str,
}

impl CheckFacts {
  /// How long heavy artifacts and videos live: the plan's limits, or the
  /// organization's shorter ones.
  fn retention(&self, state: &AppState) -> Retention {
    let days = |value: Option<i32>| value.and_then(|days| u32::try_from(days).ok());
    let limits = state
      .effective_limits(&self.plan)
      .narrowed(&crate::plans::DataControls {
        artifact_retention_days: days(self.artifact_retention_days),
        video_retention_days: days(self.video_retention_days),
        ..crate::plans::DataControls::default()
      });
    Retention {
      artifact_days: limits.artifact_days,
      video_days: limits.video_days,
    }
  }
}

/// Days a run's artifacts are kept, its videos apart.
#[derive(Debug, Clone, Copy)]
pub struct Retention {
  pub artifact_days: u32,
  pub video_days: u32,
}

/// Settles the run's job as `status`, `false` when it was settled already:
/// a report sent again after its client gave up on the first, or a sweep
/// that lost the job to its runner's report. One the platform failed is
/// never billed.
async fn settle_job(
  tx: &mut Transaction<'_, Postgres>,
  job: &RunJob,
  status: &str,
  platform: bool,
  run: Option<Uuid>,
) -> sqlx::Result<bool> {
  let token = match &job.holder {
    JobHolder::Token(hash) => Some(hash.as_slice()),
    JobHolder::Platform => None,
  };
  let settled = sqlx::query_scalar!(
    "UPDATE jobs SET status = $2, lease_until = NULL, platform_error = $3, run_id = $5
     WHERE id = $1 AND CASE WHEN $4::bytea IS NULL THEN status IN ('queued', 'offered', 'leased')
                            ELSE status = 'leased' AND token_hash = $4 END
     RETURNING id",
    job.id,
    status,
    platform,
    token,
    run,
  )
  .fetch_optional(&mut **tx)
  .await?;
  Ok(settled.is_some())
}

pub async fn record_run(state: &AppState, input: RunInput) -> anyhow::Result<Outcome> {
  let mut tx = state.db.begin().await?;
  let outcome = record_in(&mut tx, state, input).await?;
  tx.commit().await?;
  outcome.count();
  Ok(outcome)
}

async fn fetch_check_facts(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
) -> sqlx::Result<Option<(CheckFacts, RunContext)>> {
  let Some(row) = sqlx::query!(
    r#"SELECT c.name,c.kind,c.project_id,c.retries,c.degraded_ms,c.failure_threshold,c.recovery_threshold,
c.retry_delay_seconds,c.retry_backoff,c.retry_elsewhere,c.location_quorum,c.muted_until,c.version,c.severity,
o.plan,o.slug AS org_slug,p.name AS project,p.slug AS project_slug,o.artifact_retention_days,o.video_retention_days,
(ob.otlp_endpoint IS NOT NULL) AS "otlp!",
coalesce(ob.otlp_export_metrics,false) AS "otlp_export_metrics!",
coalesce(ob.otlp_export_step_spans,true) AS "otlp_export_step_spans!",
EXISTS(SELECT 1 FROM maintenance_windows w WHERE w.org_id=c.org_id AND w.starts_at<=now()
 AND maintenance_active(w,now()) AND maintenance_covers(w,c.project_id,c.id,c.tags)) AS "in_maintenance!",
($3::uuid IS NOT NULL AND EXISTS(SELECT 1 FROM runs r WHERE r.id=$3
 AND (r.status='failed' OR (r.status='error' AND coalesce(r.error_cause,'check')='check')))) AS "previous_failed!",
uuidv7() AS "run_id!"
FROM checks c JOIN organizations o ON o.id=c.org_id JOIN projects p ON p.id=c.project_id
LEFT JOIN org_observability ob ON ob.org_id=c.org_id
WHERE c.id=$1 AND c.org_id=$2 FOR SHARE OF c"#,
    input.check_id,
    input.org_id,
    input.retry_of,
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(None);
  };
  let facts = CheckFacts {
    name: row.name,
    kind: row.kind,
    project_id: row.project_id,
    retries: row.retries,
    degraded_ms: row.degraded_ms,
    failure_threshold: row.failure_threshold,
    recovery_threshold: row.recovery_threshold,
    retry_delay_seconds: row.retry_delay_seconds,
    retry_backoff: row.retry_backoff,
    retry_elsewhere: row.retry_elsewhere,
    location_quorum: row.location_quorum,
    muted_until: row.muted_until,
    version: row.version,
    severity: row.severity,
    plan: row.plan,
    org_slug: row.org_slug,
    project: row.project,
    project_slug: row.project_slug,
    otlp: row.otlp.then_some(OtlpExport {
      metrics: row.otlp_export_metrics,
      step_spans: row.otlp_export_step_spans,
    }),
    artifact_retention_days: row.artifact_retention_days,
    video_retention_days: row.video_retention_days,
    run_id: row.run_id,
  };
  let ctx = RunContext {
    in_maintenance: row.in_maintenance,
    previous_failed: row.previous_failed,
  };
  Ok(Some((facts, ctx)))
}

/// Records a result in the caller's transaction; the caller commits it and
/// then calls [`Outcome::count`].
pub async fn record_in(
  tx: &mut Transaction<'_, Postgres>,
  state: &AppState,
  mut input: RunInput,
) -> anyhow::Result<Outcome> {
  let Some((check, ctx)) = fetch_check_facts(tx, &input).await? else {
    // Deleted while the run was in flight.
    let superseded = match &input.job {
      Some(job) => !settle_job(tx, job, "cancelled", false, None).await?,
      None => false,
    };
    return Ok(Outcome::nothing(superseded));
  };
  let platform = input.report.is_platform_error();
  // Minted by the database, as job ids are, so runs order against each
  // other on one clock whichever replica records them.
  let run_id = check.run_id;
  if let Some(job) = &input.job
    && !settle_job(tx, job, "done", platform, Some(run_id)).await?
  {
    return Ok(Outcome::nothing(true));
  }

  // Slow but correct is degraded, judged here so one threshold rules every runner.
  if input.report.status == RunStatus::Passed
    && check
      .degraded_ms
      .is_some_and(|limit| i64::from(input.report.duration_ms) > i64::from(limit))
  {
    input.report.status = RunStatus::Degraded;
  }
  let status = input.report.status;
  let duration = i32::try_from(input.report.duration_ms).unwrap_or(i32::MAX);
  let manual = matches!(input.trigger, Trigger::Manual | Trigger::Api);
  let retry_left = !platform && status.is_failure() && i32::from(input.attempt) < i32::from(check.retries) && !manual;
  expire_artifacts(tx, &mut input.report.artifacts, check.retention(state)).await?;
  let flaky_tests = record_tests(tx, &input, &check, run_id, !retry_left).await?;
  let flaky = !status.is_failure() && (flaky_tests > 0 || ctx.previous_failed);
  let outbox_payload = event_payload(
    input.org_id,
    Some(check.project_id),
    EventKind::RunCompleted,
    run_completed(
      run_id,
      input.job_id(),
      input.check_id,
      input.location_id,
      status,
      input.report.duration_ms,
      input.attempt,
    ),
  )?;
  let write = RunWrite {
    run_id,
    status,
    duration,
    check_version: check.version,
    in_maintenance: ctx.in_maintenance,
    flaky,
    outbox_payload: &outbox_payload,
  };

  if retry_left || platform {
    record_unjudged(tx, &input, &write).await?;
    record_sidecars(tx, &input, &check, status).await?;
    if retry_left {
      queue_retry(tx, &input, &check, run_id).await?;
    } else if !manual && input.report.cause.is_some_and(ErrorCause::retried_elsewhere) {
      retry_platform_error(tx, &input, run_id).await?;
    }
    export_span(tx, state, &input, &check, run_id, status).await?;
    return Ok(Outcome {
      run_id,
      opened_incident: None,
      resolved_incident: None,
      superseded: false,
      silenced: false,
      counted: platform.then_some(Counted::PlatformError),
    });
  }

  let streak = record_judged(tx, &input, &write).await?;
  roll_metrics(tx, &input).await?;
  record_sidecars(tx, &input, &check, status).await?;
  heartbeat(tx, state, &input, &check.org_slug, run_id, status).await?;
  let silenced = ctx.in_maintenance || check.muted_until.is_some_and(|until| until > Utc::now());
  if !silenced {
    announce_run(tx, &input, &check, run_id, status, &streak).await?;
  }
  let mut outcome = Outcome {
    run_id,
    opened_incident: None,
    resolved_incident: None,
    superseded: false,
    silenced,
    counted: Some(Counted::Judged(status)),
  };
  if status.is_failure()
    && streak.failures >= i32::from(check.failure_threshold)
    && quorum_reached(tx, &input, &check).await?
  {
    outcome.opened_incident = Box::pin(open_or_extend(tx, &input, &check, run_id)).await?;
  } else if !status.is_failure() && streak.passes >= i32::from(check.recovery_threshold) {
    outcome.resolved_incident = recover(tx, &input, check.project_id, run_id).await?;
  }

  export_span(tx, state, &input, &check, run_id, status).await?;
  Ok(outcome)
}

async fn record_sidecars(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  status: RunStatus,
) -> sqlx::Result<()> {
  if matches!(
    check.kind.as_str(),
    "browser" | "performance" | "accessibility" | "audit" | "heap" | "webmcp"
  ) {
    note_capture(tx, input, status).await?;
  }
  if let Some(vitals) = &input.report.detail.web_vitals {
    roll_vitals(tx, input, vitals).await?;
  }
  Ok(())
}

/// Queues the operator's heartbeat for a scheduled run (or its retry) of
/// the operator's organization that passed, unless one was queued in the last minute. The
/// notifier sends it, so it arrives only while scheduling, running,
/// recording and delivering all work.
async fn heartbeat(
  tx: &mut Transaction<'_, Postgres>,
  state: &AppState,
  input: &RunInput,
  org_slug: &str,
  run_id: Uuid,
  status: RunStatus,
) -> sqlx::Result<()> {
  if status.is_failure()
    || !matches!(input.trigger, Trigger::Schedule | Trigger::Retry)
    || state.config.operator_heartbeat_url.is_none()
    || state.config.operator_org.as_deref() != Some(org_slug)
  {
    return Ok(());
  }
  sqlx::query!(
    r#"INSERT INTO notifications (org_id, event, payload)
       SELECT $1, $4, jsonb_build_object('runId', $2::uuid, 'checkId', $3::uuid)
       WHERE NOT EXISTS (SELECT 1 FROM notifications WHERE event = $4 AND id >= uuidv7(interval '-1 minute'))"#,
    input.org_id,
    run_id,
    input.check_id,
    crate::notify::HEARTBEAT,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Queues the next attempt after the backoff: where this one ran, or with
/// `retryElsewhere` at another location, judged for the same one.
async fn queue_retry(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  run_id: Uuid,
) -> sqlx::Result<()> {
  let policy = RunPolicy {
    retry_delay_seconds: u32::try_from(check.retry_delay_seconds).unwrap_or(0),
    retry_backoff: check.retry_backoff.parse().unwrap_or_default(),
    ..RunPolicy::default()
  };
  let at = if check.retry_elsewhere {
    retry_location(tx, input).await?.unwrap_or(input.location_id)
  } else {
    input.location_id
  };
  let next = Retry {
    attempt: input.attempt + 1,
    delivery: 0,
  };
  insert_retry(tx, input, run_id, at, next, policy.retry_delay(next.attempt)).await
}

/// Which attempt a retry is, and how often the platform has handed it out
/// so far.
#[derive(Debug, Clone, Copy)]
struct Retry {
  attempt: u16,
  delivery: u16,
}

/// Retries a platform error at once from another location with a runner
/// online, judged for the same location. Not when the attempt it follows
/// was one too: two in a row point at something larger than one runner,
/// and the next scheduled run tries again anyway. It is the same attempt
/// delivered again, so it spends none of the check's retries and captures
/// what the attempt it stands in for would have.
async fn retry_platform_error(tx: &mut Transaction<'_, Postgres>, input: &RunInput, run_id: Uuid) -> sqlx::Result<()> {
  if let Some(previous) = input.retry_of {
    let repeated = sqlx::query_scalar!(
      r#"SELECT coalesce(error_cause IN ('platform', 'tunnel_offline', 'configuration'), false) AS "repeated!"
       FROM runs WHERE id = $1"#,
      previous,
    )
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false);
    if repeated {
      return Ok(());
    }
  }
  let again = Retry {
    attempt: input.attempt,
    delivery: input.delivery,
  };
  match retry_location(tx, input).await? {
    Some(at) => insert_retry(tx, input, run_id, at, again, 0).await,
    None => Ok(()),
  }
}

async fn insert_retry(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  run_id: Uuid,
  at: Uuid,
  retry: Retry,
  delay_seconds: u32,
) -> sqlx::Result<()> {
  let judged = input.judged_location();
  sqlx::query!(
    r#"INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, attempt, delivery, retry_of,
                         scheduled_at, judged_location_id)
       SELECT $1, c.project_id, $2, $3, 'run', 'retry', $4, $8, $5, now() + make_interval(secs => $6), $7
       FROM checks c WHERE c.id = $2"#,
    input.org_id,
    input.check_id,
    at,
    i16::try_from(retry.attempt).unwrap_or(i16::MAX),
    run_id,
    f64::from(delay_seconds),
    (at != judged).then_some(judged),
    i16::try_from(retry.delivery).unwrap_or(i16::MAX),
  )
  .execute(&mut **tx)
  .await?;
  wake_location(&mut **tx, at).await
}

/// Another of the check's locations to retry a failed attempt from: one not paused
/// and with a runner online, preferring locations not already failing and
/// coming back to the judged location only when nothing else is left.
/// `None` when no other location could take it.
async fn retry_location(tx: &mut Transaction<'_, Postgres>, input: &RunInput) -> sqlx::Result<Option<Uuid>> {
  sqlx::query_scalar!(
    "SELECT retry_location($1, $2, $3)",
    input.check_id,
    input.location_id,
    input.judged_location(),
  )
  .fetch_one(&mut **tx)
  .await
}

/// Whether enough locations are past the failure threshold to open an
/// incident, or one is already open and this location joins it. The quorum
/// never exceeds the locations the check runs from, so removing one cannot
/// leave a check that can never alert.
async fn quorum_reached(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
) -> sqlx::Result<bool> {
  if check.location_quorum <= 1 {
    return Ok(true);
  }
  sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM incidents WHERE check_id = $1 AND status <> 'resolved')
           OR (SELECT count(*) FROM check_state WHERE check_id = $1 AND consecutive_failures >= $2)
              >= least($3::int, (SELECT count(*) FROM check_locations WHERE check_id = $1)::int) AS "reached!""#,
    input.check_id,
    i32::from(check.failure_threshold),
    i32::from(check.location_quorum),
  )
  .fetch_one(&mut **tx)
  .await
}

/// Records a browser check attempt's tests beside its run, and returns how
/// many passed after failing in an earlier attempt of the same retry chain.
/// A platform error's tests say nothing about the target, so they are not
/// recorded.
async fn record_tests(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  run_id: Uuid,
  is_final: bool,
) -> sqlx::Result<i64> {
  let Some(tests) = input
    .report
    .results
    .as_ref()
    .filter(|_| check.kind == "browser" && !input.report.is_platform_error())
  else {
    return Ok(0);
  };
  let first_run = match input.retry_of {
    Some(previous) => results::chain_root(&mut **tx, previous).await?.unwrap_or(previous),
    None => run_id,
  };
  let attempt = results::CheckAttempt {
    org: input.org_id,
    project: check.project_id,
    check: input.check_id,
    run: run_id,
    first_run,
    attempt: input.attempt,
    delivery: input.delivery,
    is_final,
    runner: input.runner_id,
    location: input.location_id,
    artifacts: &input.report.artifacts,
  };
  let recorded = results::record_check(tx, &attempt, tests).await?;
  if recorded == 0 || first_run == run_id {
    return Ok(0);
  }
  results::flaky_tests(tx, first_run, run_id).await
}

/// Inserts an unjudged run (retry pending or platform error), rolls its
/// unjudged hourly counter, and enqueues its `run.completed` event in one
/// Postgres round trip.
async fn record_unjudged(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  write: &RunWrite<'_>,
) -> anyhow::Result<()> {
  let trace = input.report.trace.as_ref().filter(|trace| trace.is_valid());
  let browser = input.report.browser.as_ref();
  let error_cause = input
    .report
    .cause
    .filter(|_| write.status == RunStatus::Error)
    .map(ErrorCause::as_str);
  sqlx::query!(
    r#"WITH ins AS (
         INSERT INTO runs (id, org_id, check_id, location_id, job_id, trigger, status, attempt, started_at,
                           duration_ms, error, detail, artifacts, in_maintenance, retry_of, check_version, error_cause,
                           flaky, runner_id, runner_name, runner_version, ferridriver_version, browser_name,
                           browser_version, trace_id, span_id, tunnel_id, tunnel_name, readings)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                $19::uuid, rn.name, rn.version, rn.ferridriver_version, $20, $21, $22, $23, t.id, t.name, j.readings
         FROM (SELECT 1) AS one LEFT JOIN runners rn ON rn.id = $19
         LEFT JOIN jobs j ON j.id = $5 LEFT JOIN tunnels t ON t.id = j.tunnel_id
       ), rolled AS (
         INSERT INTO check_unjudged_hourly (check_id, location_id, hour, runs, duration_sum)
         VALUES ($3, $4, date_trunc('hour', $9::timestamptz), 1, $24)
         ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
           runs = check_unjudged_hourly.runs + 1,
           duration_sum = check_unjudged_hourly.duration_sum + EXCLUDED.duration_sum
       )
       INSERT INTO event_outbox (payload) VALUES ($25)"#,
    write.run_id,
    input.org_id,
    input.check_id,
    input.location_id,
    input.job_id(),
    input.trigger.as_str(),
    write.status.as_str(),
    i16::try_from(input.attempt).unwrap_or(i16::MAX),
    input.report.started_at,
    write.duration,
    input.report.error.as_deref(),
    serde_json::to_value(&input.report.detail)?,
    serde_json::to_value(&input.report.artifacts)?,
    write.in_maintenance,
    input.retry_of,
    write.check_version,
    error_cause,
    write.flaky,
    input.runner_id,
    browser.map(|b| b.name.as_str()),
    browser.map(|b| prefix(&b.version, 100)),
    trace.map(|t| t.trace_id.as_str()),
    trace.map(|t| t.span_id.as_str()),
    i64::from(write.duration),
    write.outbox_payload,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Inserts a judged run, rolls its hourly stats, advances its check state,
/// and enqueues its `run.completed` event in one Postgres round trip.
async fn record_judged(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  write: &RunWrite<'_>,
) -> anyhow::Result<Streak> {
  let trace = input.report.trace.as_ref().filter(|trace| trace.is_valid());
  let browser = input.report.browser.as_ref();
  let histogram = stats::single(u32::try_from(write.duration).unwrap_or(0));
  let failed = write.status.is_failure();
  let failed_int = i32::from(failed);
  let error_cause = input
    .report
    .cause
    .filter(|_| write.status == RunStatus::Error)
    .map(ErrorCause::as_str);
  let row = sqlx::query!(
    r#"WITH ins AS (
         INSERT INTO runs (id, org_id, check_id, location_id, job_id, trigger, status, attempt, started_at,
                           duration_ms, error, detail, artifacts, in_maintenance, retry_of, check_version, error_cause,
                           flaky, runner_id, runner_name, runner_version, ferridriver_version, browser_name,
                           browser_version, trace_id, span_id, tunnel_id, tunnel_name, readings)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                $19::uuid, rn.name, rn.version, rn.ferridriver_version, $20, $21, $22, $23, t.id, t.name, j.readings
         FROM (SELECT 1) AS one LEFT JOIN runners rn ON rn.id = $19
         LEFT JOIN jobs j ON j.id = $5 LEFT JOIN tunnels t ON t.id = j.tunnel_id
       ), rolled AS (
         INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum,
                                         histogram, maintenance_runs, maintenance_failures, flaky)
         VALUES ($3, $4, date_trunc('hour', $9::timestamptz), 1, $24, $25, $26, $27, $28, $29, $30)
         ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
           runs = check_stats_hourly.runs + 1,
           failures = check_stats_hourly.failures + EXCLUDED.failures,
           degraded = check_stats_hourly.degraded + EXCLUDED.degraded,
           duration_sum = check_stats_hourly.duration_sum + EXCLUDED.duration_sum,
           histogram = int_array_add(check_stats_hourly.histogram, EXCLUDED.histogram),
           maintenance_runs = check_stats_hourly.maintenance_runs + EXCLUDED.maintenance_runs,
           maintenance_failures = check_stats_hourly.maintenance_failures + EXCLUDED.maintenance_failures,
           flaky = check_stats_hourly.flaky + EXCLUDED.flaky
       ), state AS (
         INSERT INTO check_state (check_id, location_id, status, consecutive_failures, consecutive_passes,
                                  last_run_id, last_run_at, last_duration_ms)
         VALUES ($3, $31, $7, $24, $32, $1, $9, $10)
         ON CONFLICT (check_id, location_id) DO UPDATE SET
           status = EXCLUDED.status,
           consecutive_failures = CASE WHEN $33 THEN check_state.consecutive_failures + 1 ELSE 0 END,
           consecutive_passes = CASE WHEN $33 THEN 0 ELSE check_state.consecutive_passes + 1 END,
           last_run_id = EXCLUDED.last_run_id,
           last_run_at = EXCLUDED.last_run_at,
           last_duration_ms = EXCLUDED.last_duration_ms
         RETURNING consecutive_failures, consecutive_passes, old.consecutive_failures AS ended,
                   old.status AS was, old.last_run_id AS before
       ), outbox AS (
         INSERT INTO event_outbox (payload) VALUES ($34)
       )
       SELECT consecutive_failures, consecutive_passes, ended AS "ended?", was AS "was?", before AS "before?"
       FROM state"#,
    write.run_id,
    input.org_id,
    input.check_id,
    input.location_id,
    input.job_id(),
    input.trigger.as_str(),
    write.status.as_str(),
    i16::try_from(input.attempt).unwrap_or(i16::MAX),
    input.report.started_at,
    write.duration,
    input.report.error.as_deref(),
    serde_json::to_value(&input.report.detail)?,
    serde_json::to_value(&input.report.artifacts)?,
    write.in_maintenance,
    input.retry_of,
    write.check_version,
    error_cause,
    write.flaky,
    input.runner_id,
    browser.map(|b| b.name.as_str()),
    browser.map(|b| prefix(&b.version, 100)),
    trace.map(|t| t.trace_id.as_str()),
    trace.map(|t| t.span_id.as_str()),
    failed_int,
    i32::from(write.status == RunStatus::Degraded),
    i64::from(write.duration),
    &histogram[..],
    i32::from(write.in_maintenance),
    failed_int * i32::from(write.in_maintenance),
    i32::from(write.flaky),
    input.judged_location(),
    i32::from(!failed),
    failed,
    write.outbox_payload,
  )
  .fetch_one(&mut **tx)
  .await?;
  keep_transition(tx, write.run_id, write.status, row.was.as_deref(), row.before).await?;
  Ok(Streak {
    failures: row.consecutive_failures,
    passes: row.consecutive_passes,
    ended_failures: if failed { 0 } else { row.ended.unwrap_or(0) },
  })
}

async fn keep_transition(
  tx: &mut Transaction<'_, Postgres>,
  run_id: Uuid,
  status: RunStatus,
  was: Option<&str>,
  before: Option<Uuid>,
) -> sqlx::Result<()> {
  if was.is_some_and(|prev| prev != status.as_str()) {
    let keep: Vec<Uuid> = [Some(run_id), before].into_iter().flatten().collect();
    sqlx::query!("UPDATE runs SET keep = true WHERE id = ANY($1) AND NOT keep", &keep)
      .execute(&mut **tx)
      .await?;
  }
  Ok(())
}

/// Queues the run's span for the organization's OTLP collector, in the
/// run's own transaction, when it has one.
async fn export_span(
  tx: &mut Transaction<'_, Postgres>,
  state: &AppState,
  input: &RunInput,
  check: &CheckFacts,
  run_id: Uuid,
  status: RunStatus,
) -> sqlx::Result<()> {
  let Some(otlp) = check.otlp else {
    return Ok(());
  };
  let place = sqlx::query!(
    r#"SELECT l.slug, l.name, (SELECT name FROM runners WHERE id = $2) AS "runner?"
       FROM locations l WHERE l.id = $1"#,
    input.location_id,
    input.runner_id,
  )
  .fetch_one(&mut **tx)
  .await?;
  let run_span = crate::notify::otlp::RunSpan {
    organization: &check.org_slug,
    run_id,
    run_url: state
      .config
      .link(&format!("/{}/{}/runs/{run_id}", check.org_slug, check.project_slug)),
    check_id: input.check_id,
    check_name: &check.name,
    check_kind: &check.kind,
    project: &check.project,
    location_slug: &place.slug,
    location_name: &place.name,
    status: status.as_str(),
    attempt: input.attempt,
    trigger: input.trigger.as_str(),
    runner: place.runner.as_deref(),
    report: &input.report,
  };
  let mut body = crate::notify::otlp::export_request(&run_span);
  if !otlp.step_spans
    && let Some(spans) = body
      .pointer_mut("/resourceSpans/0/scopeSpans/0/spans")
      .and_then(serde_json::Value::as_array_mut)
  {
    spans.truncate(1);
  }
  sqlx::query!(
    "INSERT INTO notifications (org_id, event, payload) VALUES ($1, 'otlp.span', $2)",
    input.org_id,
    body,
  )
  .execute(&mut **tx)
  .await?;
  if otlp.metrics {
    let metrics_body = crate::notify::otlp::export_metrics_request(&run_span);
    sqlx::query!(
      "INSERT INTO notifications (org_id, event, payload) VALUES ($1, 'otlp.metrics', $2)",
      input.org_id,
      metrics_body,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

/// Heavy artifacts get the organization's artifact retention and videos
/// their own; the network log and anything the run summary depends on live
/// as long as the run.
pub(crate) async fn expire_artifacts(
  tx: &mut Transaction<'_, Postgres>,
  artifacts: &mut [Artifact],
  retention: Retention,
) -> sqlx::Result<()> {
  let now = Utc::now();
  let after = |days: u32| now + chrono::Days::new(u64::from(days));
  let mut keys = Vec::new();
  let mut expires = Vec::new();
  for artifact in artifacts.iter_mut() {
    let expires_at = match artifact.kind() {
      ArtifactKind::Detail | ArtifactKind::Log => continue,
      ArtifactKind::Video => after(retention.video_days),
      _ => after(retention.artifact_days),
    };
    artifact.expires_at = Some(expires_at);
    keys.push(artifact.key.clone());
    expires.push(expires_at);
  }
  if !keys.is_empty() {
    sqlx::query!(
      "INSERT INTO artifact_expiry (key, expires_at)
       SELECT * FROM unnest($1::text[], $2::timestamptz[])
       ON CONFLICT (key) DO UPDATE SET expires_at = EXCLUDED.expires_at",
      &keys,
      &expires,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

/// What this location kept, for the next job's capture directive: kept
/// failures count up through an outage and reset on a pass, and a passing
/// run that kept its trace is the new baseline.
async fn note_capture(tx: &mut Transaction<'_, Postgres>, input: &RunInput, status: RunStatus) -> sqlx::Result<()> {
  let kept = input.report.artifacts.iter().any(|a| {
    matches!(
      a.kind(),
      ArtifactKind::Trace | ArtifactKind::Video | ArtifactKind::PerfTrace
    )
  });
  let failed = status.is_failure();
  if !kept && failed {
    return Ok(());
  }
  sqlx::query!(
    r#"INSERT INTO capture_state AS cs (check_id, location_id, kept_failures, last_kept_failure_at, last_baseline_at)
       VALUES ($1, $2, CASE WHEN $3 THEN 1 ELSE 0 END,
               CASE WHEN $3 THEN now() END, CASE WHEN $4 AND NOT $3 THEN now() END)
       ON CONFLICT (check_id, location_id) DO UPDATE SET
         kept_failures = CASE WHEN $3 THEN cs.kept_failures + 1 ELSE 0 END,
         last_kept_failure_at = CASE WHEN $3 THEN now() ELSE cs.last_kept_failure_at END,
         last_baseline_at = CASE WHEN $4 AND NOT $3 THEN now() ELSE cs.last_baseline_at END
       WHERE $3 OR $4 OR cs.kept_failures <> 0"#,
    input.check_id,
    input.location_id,
    failed,
    kept,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

fn run_completed(
  run_id: Uuid,
  job_id: Option<Uuid>,
  check_id: Uuid,
  location_id: Uuid,
  status: RunStatus,
  duration_ms: u32,
  attempt: u16,
) -> serde_json::Value {
  json!({
    "runId": run_id,
    "jobId": job_id,
    "checkId": check_id,
    "locationId": location_id,
    "status": status,
    "durationMs": duration_ms,
    "attempt": attempt,
  })
}

/// A batch of runs recorded as not run.
#[derive(Debug, Clone, Copy)]
pub struct Late {
  /// Runs recorded as not run.
  pub recorded: usize,
  /// Jobs the batch took, those whose check could not be read now among
  /// them: fewer than asked for means none are left.
  pub taken: usize,
}

/// Records up to `limit` scheduled runs still queued past their deadline
/// as not run, in one transaction, as [`record_not_run`] does. Nor is one
/// retried, since a retry would start later still. Jobs are taken with
/// `SKIP LOCKED`, so replicas settle different ones.
pub async fn record_late(state: &AppState, limit: i64, error: &str) -> anyhow::Result<Late> {
  let mut tx = state.db.begin().await?;
  let jobs = sqlx::query_scalar!(
    "SELECT id FROM jobs
     WHERE status = 'queued' AND deadline <= now() AND kind = 'run' AND check_id IS NOT NULL
     ORDER BY deadline LIMIT $1
     FOR UPDATE SKIP LOCKED",
    limit,
  )
  .fetch_all(&mut *tx)
  .await?;
  let errors = vec![error.to_owned(); jobs.len()];
  let recorded = record_not_run(&mut tx, state, &jobs, &errors, false).await?;
  tx.commit().await?;
  Ok(Late {
    recorded,
    taken: jobs.len(),
  })
}

/// Records run jobs the platform settles without a runner's report as not
/// run, each with its error, writing what [`record_in`] writes for a
/// platform error: the job settled, the run, its unjudged rollup, its span,
/// its event and, with `retry_elsewhere`, a retry at another of the check's
/// locations unless a person asked for the run or it already retried a
/// platform error. Like any platform error it is never judged, so it moves
/// no check state, incident, webhook or operator heartbeat. The caller holds
/// the jobs locked in `tx`. A job whose check is locked (being changed or
/// deleted) is left as it is rather than waited for, as the check's lock
/// comes first everywhere else. Returns how many were recorded.
pub async fn record_not_run(
  tx: &mut Transaction<'_, Postgres>,
  state: &AppState,
  jobs: &[Uuid],
  errors: &[String],
  retry_elsewhere: bool,
) -> anyhow::Result<usize> {
  if jobs.is_empty() {
    return Ok(0);
  }
  let report = not_run("");
  let runs = sqlx::query_as!(
    NotRun,
    r#"WITH picked AS (
         SELECT p.id, p.error, j.check_id, uuidv7() AS run_id
         FROM unnest($1::uuid[], $2::text[]) AS p(id, error) JOIN jobs j ON j.id = p.id
         WHERE j.kind = 'run' AND j.check_id IS NOT NULL
       ),
       held AS (
         SELECT c.id FROM checks c WHERE c.id IN (SELECT check_id FROM picked)
         FOR SHARE OF c SKIP LOCKED
       ),
       settled AS (
         UPDATE jobs j SET status = 'done', lease_until = NULL, platform_error = true, run_id = p.run_id
         FROM picked p JOIN held h ON h.id = p.check_id
         WHERE j.id = p.id
         RETURNING j.run_id, p.error, j.id, j.org_id, j.check_id, j.location_id, j.runner_id, j.trigger, j.attempt,
                   j.delivery, j.retry_of, j.judged_location_id, j.tunnel_id, j.readings
       ),
       recorded AS (
         INSERT INTO runs (id, org_id, check_id, location_id, job_id, trigger, status, attempt, started_at, duration_ms,
                           error, detail, artifacts, in_maintenance, retry_of, check_version, error_cause, flaky,
                           runner_id, runner_name, runner_version, ferridriver_version, tunnel_id, tunnel_name,
                           readings)
         SELECT s.run_id, s.org_id, s.check_id, s.location_id, s.id, s.trigger, 'error', s.attempt, $3, 0, s.error,
                $4, $5,
                EXISTS (SELECT 1 FROM maintenance_windows w
                        WHERE w.org_id = s.org_id AND w.starts_at <= now() AND maintenance_active(w, now())
                          AND maintenance_covers(w, c.project_id, c.id, c.tags)),
                s.retry_of, c.version, 'platform', false, s.runner_id, rn.name, rn.version, rn.ferridriver_version,
                t.id, t.name, s.readings
         FROM settled s JOIN checks c ON c.id = s.check_id
         LEFT JOIN runners rn ON rn.id = s.runner_id LEFT JOIN tunnels t ON t.id = s.tunnel_id
         RETURNING id, org_id, check_id, location_id, job_id, attempt, error
       ),
       rolled AS (
         INSERT INTO check_unjudged_hourly (check_id, location_id, hour, runs, duration_sum)
         SELECT check_id, location_id, date_trunc('hour', $3::timestamptz), count(*)::integer, 0 FROM recorded
         GROUP BY check_id, location_id
         ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
           runs = check_unjudged_hourly.runs + EXCLUDED.runs,
           duration_sum = check_unjudged_hourly.duration_sum + EXCLUDED.duration_sum
       ),
       retried AS (
         INSERT INTO jobs (org_id, project_id, check_id, location_id, kind, trigger, attempt, delivery, retry_of,
                           scheduled_at, judged_location_id)
         SELECT s.org_id, c.project_id, s.check_id, at.location_id, 'run', 'retry', s.attempt, s.delivery, s.run_id,
                now(), nullif(coalesce(s.judged_location_id, s.location_id), at.location_id)
         FROM settled s JOIN checks c ON c.id = s.check_id
         CROSS JOIN LATERAL (SELECT retry_location(s.check_id, s.location_id,
                                                   coalesce(s.judged_location_id, s.location_id)) AS location_id) at
         -- As retry_platform_error decides for one run.
         WHERE $6 AND at.location_id IS NOT NULL AND s.trigger NOT IN ('manual', 'api')
           AND NOT coalesce((SELECT p.error_cause IN ('platform', 'tunnel_offline', 'configuration')
                             FROM runs p WHERE p.id = s.retry_of), false)
         RETURNING location_id
       )
       SELECT r.id, r.org_id, r.check_id, r.location_id AS "location_id!", r.job_id AS "job_id!", r.attempt,
              r.error AS "error!", c.project_id,
              (SELECT array_agg(DISTINCT location_id) FROM retried) AS "retried_at: Vec<Uuid>"
       FROM recorded r JOIN checks c ON c.id = r.check_id"#,
    jobs,
    errors,
    report.started_at,
    serde_json::to_value(&report.detail)?,
    serde_json::to_value(&report.artifacts)?,
    retry_elsewhere,
  )
  .fetch_all(&mut **tx)
  .await?;
  export_not_run_spans(
    tx,
    state,
    &runs.iter().map(|run| (run.id, run.error.as_str())).collect::<Vec<_>>(),
  )
  .await?;
  crate::events::publish_soon(&mut **tx, runs.iter().map(NotRun::event)).await?;
  if let Some(locations) = runs.first().and_then(|run| run.retried_at.as_deref()) {
    wake_locations(&mut **tx, locations).await?;
  }
  metrics::counter!("ferricheck_platform_errors_total").increment(runs.len() as u64);
  Ok(runs.len())
}

/// A run [`record_not_run`] recorded.
struct NotRun {
  id: Uuid,
  org_id: Uuid,
  check_id: Uuid,
  location_id: Uuid,
  job_id: Uuid,
  attempt: i16,
  error: String,
  project_id: Uuid,
  retried_at: Option<Vec<Uuid>>,
}

impl NotRun {
  fn event(&self) -> (Uuid, Option<Uuid>, EventKind, serde_json::Value) {
    (
      self.org_id,
      Some(self.project_id),
      EventKind::RunCompleted,
      run_completed(
        self.id,
        Some(self.job_id),
        self.check_id,
        self.location_id,
        RunStatus::Error,
        0,
        u16::try_from(self.attempt).unwrap_or(0),
      ),
    )
  }
}

/// What the platform reports for a run nothing started.
fn not_run(error: &str) -> RunReport {
  RunReport {
    status: RunStatus::Error,
    started_at: Utc::now(),
    duration_ms: 0,
    error: Some(error.to_owned()),
    cause: Some(ErrorCause::Platform),
    detail: ferricheck_core::protocol::RunDetail::default(),
    artifacts: Vec::new(),
    trace: None,
    browser: None,
    results: None,
  }
}

/// The spans of runs recorded as not run, each with its error, whose
/// organization exports them, as [`export_span`] writes one.
async fn export_not_run_spans(
  tx: &mut Transaction<'_, Postgres>,
  state: &AppState,
  runs: &[(Uuid, &str)],
) -> anyhow::Result<()> {
  let (ids, errors): (Vec<Uuid>, Vec<&str>) = runs.iter().copied().unzip();
  let spans = sqlx::query!(
    r#"SELECT r.id, r.org_id, r.check_id, r.attempt, r.trigger, o.slug AS org_slug, c.name AS check_name, c.kind,
              p.name AS project, p.slug AS project_slug, l.slug AS location_slug, l.name AS location_name,
              rn.name AS "runner?", ob.otlp_export_metrics
       FROM runs r JOIN checks c ON c.id = r.check_id JOIN organizations o ON o.id = r.org_id
       JOIN projects p ON p.id = c.project_id JOIN locations l ON l.id = r.location_id
       JOIN org_observability ob ON ob.org_id = r.org_id AND ob.otlp_endpoint IS NOT NULL
       LEFT JOIN runners rn ON rn.id = r.runner_id
       WHERE r.id = ANY($1)"#,
    &ids,
  )
  .fetch_all(&mut **tx)
  .await?;
  if spans.is_empty() {
    return Ok(());
  }
  let mut orgs = Vec::with_capacity(spans.len());
  let mut events = Vec::with_capacity(spans.len());
  let mut bodies = Vec::with_capacity(spans.len());
  for span in &spans {
    let error = ids.iter().position(|id| *id == span.id).map_or("", |at| errors[at]);
    let report = not_run(error);
    let run_span = crate::notify::otlp::RunSpan {
      organization: &span.org_slug,
      run_id: span.id,
      run_url: state
        .config
        .link(&format!("/{}/{}/runs/{}", span.org_slug, span.project_slug, span.id)),
      check_id: span.check_id,
      check_name: &span.check_name,
      check_kind: &span.kind,
      project: &span.project,
      location_slug: &span.location_slug,
      location_name: &span.location_name,
      status: RunStatus::Error.as_str(),
      attempt: u16::try_from(span.attempt).unwrap_or(0),
      trigger: &span.trigger,
      runner: span.runner.as_deref(),
      report: &report,
    };
    orgs.push(span.org_id);
    events.push("otlp.span".to_owned());
    bodies.push(crate::notify::otlp::export_request(&run_span));
    if span.otlp_export_metrics {
      orgs.push(span.org_id);
      events.push("otlp.metrics".to_owned());
      bodies.push(crate::notify::otlp::export_metrics_request(&run_span));
    }
  }
  sqlx::query!(
    "INSERT INTO notifications (org_id, event, payload) SELECT * FROM unnest($1::uuid[], $2::text[], $3::jsonb[])",
    &orgs,
    &events,
    &bodies,
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

async fn roll_metrics(tx: &mut Transaction<'_, Postgres>, input: &RunInput) -> sqlx::Result<()> {
  let metrics = &input.report.detail.metrics;
  if !metrics.is_empty() {
    let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
    let units: Vec<Option<&str>> = metrics.iter().map(|m| m.unit.as_deref()).collect();
    let values: Vec<f64> = metrics.iter().map(|m| m.value).collect();
    // One row per name, however many tests of the run recorded it.
    sqlx::query!(
      r#"INSERT INTO check_metrics_hourly (check_id, location_id, hour, name, unit, samples, total, minimum, maximum)
         SELECT $1, $2, date_trunc('hour', $3::timestamptz), m.name, (array_agg(m.unit ORDER BY m.at DESC))[1], count(*)::integer,
                sum(m.value), min(m.value), max(m.value)
         FROM unnest($4::text[], $5::text[], $6::float8[]) WITH ORDINALITY AS m(name, unit, value, at)
         GROUP BY m.name
         ON CONFLICT (check_id, name, hour, location_id) DO UPDATE SET
           unit = coalesce(EXCLUDED.unit, check_metrics_hourly.unit),
           samples = check_metrics_hourly.samples + EXCLUDED.samples,
           total = check_metrics_hourly.total + EXCLUDED.total,
           minimum = least(check_metrics_hourly.minimum, EXCLUDED.minimum),
           maximum = greatest(check_metrics_hourly.maximum, EXCLUDED.maximum)"#,
      input.check_id,
      input.location_id,
      input.report.started_at,
      &names as &[&str],
      &units as &[Option<&str>],
      &values,
    )
    .execute(&mut **tx)
    .await?;
  }
  Ok(())
}

async fn roll_vitals(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  vitals: &ferricheck_core::protocol::WebVitals,
) -> sqlx::Result<()> {
  let part = |value: Option<f64>| (i32::from(value.is_some()), value.unwrap_or(0.0));
  let (lcp_samples, lcp) = part(vitals.lcp_ms);
  let (fcp_samples, fcp) = part(vitals.fcp_ms);
  let (cls_samples, cls) = part(vitals.cls);
  let (ttfb_samples, ttfb) = part(vitals.ttfb_ms);
  let (load_samples, load) = part(vitals.load_ms);
  sqlx::query!(
    r#"INSERT INTO check_vitals_hourly (check_id, location_id, hour, samples, lcp_samples, lcp_sum, fcp_samples, fcp_sum,
                                        cls_samples, cls_sum, ttfb_samples, ttfb_sum, load_samples, load_sum,
                                        requests_sum, transfer_sum)
       VALUES ($1, $2, date_trunc('hour', $3::timestamptz), 1, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
       ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
         samples = check_vitals_hourly.samples + 1,
         lcp_samples = check_vitals_hourly.lcp_samples + EXCLUDED.lcp_samples,
         lcp_sum = check_vitals_hourly.lcp_sum + EXCLUDED.lcp_sum,
         fcp_samples = check_vitals_hourly.fcp_samples + EXCLUDED.fcp_samples,
         fcp_sum = check_vitals_hourly.fcp_sum + EXCLUDED.fcp_sum,
         cls_samples = check_vitals_hourly.cls_samples + EXCLUDED.cls_samples,
         cls_sum = check_vitals_hourly.cls_sum + EXCLUDED.cls_sum,
         ttfb_samples = check_vitals_hourly.ttfb_samples + EXCLUDED.ttfb_samples,
         ttfb_sum = check_vitals_hourly.ttfb_sum + EXCLUDED.ttfb_sum,
         load_samples = check_vitals_hourly.load_samples + EXCLUDED.load_samples,
         load_sum = check_vitals_hourly.load_sum + EXCLUDED.load_sum,
         requests_sum = check_vitals_hourly.requests_sum + EXCLUDED.requests_sum,
         transfer_sum = check_vitals_hourly.transfer_sum + EXCLUDED.transfer_sum"#,
    input.check_id,
    input.location_id,
    input.report.started_at,
    lcp_samples,
    lcp,
    fcp_samples,
    fcp,
    cls_samples,
    cls,
    ttfb_samples,
    ttfb,
    load_samples,
    load,
    i64::from(vitals.requests),
    i64::from(vitals.transfer_bytes),
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// A location's streak after a run, and the failing streak it ended.
struct Streak {
  failures: i32,
  passes: i32,
  ended_failures: i32,
}

/// Tells subscribed webhooks a judged run failed, or that a location's
/// failing streak ended.
async fn announce_run(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  run_id: Uuid,
  status: RunStatus,
  streak: &Streak,
) -> sqlx::Result<()> {
  let (event, data) = if status.is_failure() {
    (
      WebhookEvent::RunFailed,
      json!({ "runId": run_id, "checkId": input.check_id, "checkName": check.name,
              "locationId": input.judged_location(), "status": status, "error": input.report.error,
              "attempt": input.attempt, "consecutiveFailures": streak.failures }),
    )
  } else if streak.ended_failures > 0 {
    (
      WebhookEvent::RunRecovered,
      json!({ "runId": run_id, "checkId": input.check_id, "checkName": check.name,
              "locationId": input.judged_location(), "status": status, "failedRuns": streak.ended_failures }),
    )
  } else {
    return Ok(());
  };
  crate::notify::emit(&mut **tx, input.org_id, event, data).await
}

#[derive(sqlx::FromRow)]
struct ProjectIncidentPolicy {
  reopen_cooldown_seconds: i32,
  incident_grouping_window_seconds: i32,
  now: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct RecentResolvedIncident {
  id: Uuid,
  resolved_at: Option<DateTime<Utc>>,
  resolution: Option<String>,
}

/// Candidate open top-level incident in the same project considered for
/// automatic cascading-outage grouping.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct GroupingCandidate {
  pub id: Uuid,
  pub number: i32,
  pub title: String,
  pub opened_at: DateTime<Utc>,
  pub parent_id: Option<Uuid>,
  pub status: String,
}

/// Whether a recently resolved incident for the same check should be reopened
/// instead of creating a duplicate incident (flapping protection). Only
/// auto-resolved (`fixed`) incidents may be reopened; manually dismissed ones
/// (`not_an_incident`, `wont_fix`) stay closed.
#[must_use]
pub(crate) fn should_reopen_for_cooldown(
  resolved_at: Option<DateTime<Utc>>,
  resolution: Option<&str>,
  now: DateTime<Utc>,
  cooldown_seconds: i32,
) -> bool {
  if cooldown_seconds <= 0 || resolution != Some("fixed") {
    return false;
  }
  let Some(resolved_at) = resolved_at else {
    return false;
  };
  let elapsed = now.signed_duration_since(resolved_at);
  elapsed >= chrono::Duration::zero() && elapsed <= chrono::Duration::seconds(i64::from(cooldown_seconds))
}

/// Picks the earliest still-open top-level incident opened within
/// `window_seconds` of `now` (excluding `self_id`) to act as parent for a
/// cascading outage.
#[must_use]
pub(crate) fn select_grouping_parent(
  candidates: &[GroupingCandidate],
  self_id: Uuid,
  now: DateTime<Utc>,
  window_seconds: i32,
) -> Option<&GroupingCandidate> {
  if window_seconds <= 0 {
    return None;
  }
  let window = chrono::Duration::seconds(i64::from(window_seconds));
  candidates
    .iter()
    .filter(|candidate| {
      candidate.id != self_id
        && candidate.parent_id.is_none()
        && matches!(candidate.status.as_str(), "open" | "acknowledged")
        && now.signed_duration_since(candidate.opened_at) >= chrono::Duration::zero()
        && now.signed_duration_since(candidate.opened_at) <= window
    })
    .min_by_key(|candidate| (candidate.opened_at, candidate.id))
}

async fn try_reopen_in_cooldown(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  run_id: Uuid,
  policy: &ProjectIncidentPolicy,
) -> anyhow::Result<bool> {
  if policy.reopen_cooldown_seconds <= 0 {
    return Ok(false);
  }
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let recent = sqlx::query_as::<_, RecentResolvedIncident>(
    "SELECT id, resolved_at, resolution
     FROM incidents
     WHERE check_id = $1 AND status = 'resolved' AND resolved_at IS NOT NULL
     ORDER BY resolved_at DESC, id DESC
     LIMIT 1
     FOR UPDATE",
  )
  .bind(input.check_id)
  .fetch_optional(&mut **tx)
  .await?;

  let Some(recent) = recent else {
    return Ok(false);
  };
  if !should_reopen_for_cooldown(
    recent.resolved_at,
    recent.resolution.as_deref(),
    policy.now,
    policy.reopen_cooldown_seconds,
  ) {
    return Ok(false);
  }

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let reopened = sqlx::query_scalar::<_, Uuid>(
    "UPDATE incidents
     SET status = 'open',
         acknowledged_at = NULL,
         acknowledged_by = NULL,
         resolved_at = NULL,
         resolution = NULL,
         last_run_id = $2,
         failing_locations = CASE WHEN $3 = ANY(failing_locations) THEN failing_locations
                                  ELSE array_append(failing_locations, $3) END
     WHERE id = $1
       AND status = 'resolved'
       AND resolution = 'fixed'
       AND NOT EXISTS (SELECT 1 FROM incidents o WHERE o.check_id = $4 AND o.status <> 'resolved')
     RETURNING id",
  )
  .bind(recent.id)
  .bind(run_id)
  .bind(input.judged_location())
  .bind(input.check_id)
  .fetch_optional(&mut **tx)
  .await?;

  let Some(reopened_id) = reopened else {
    return Ok(false);
  };
  let body = match input.report.error.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
    Some(err) => format!(
      "Reopened within {}s cooldown: {}",
      policy.reopen_cooldown_seconds,
      first_line(err, 140)
    ),
    None => format!("Reopened within {}s cooldown", policy.reopen_cooldown_seconds),
  };
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query("INSERT INTO incident_events (incident_id, kind, body, run_id) VALUES ($1, 'reopened', $2, $3)")
    .bind(reopened_id)
    .bind(&body)
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
  // Previous resolution deleted escalation_runs and sent a resolved alert;
  // restart alerting/status automation unless an open parent already pages.
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let under_open_parent = sqlx::query_scalar::<_, bool>(
    "SELECT EXISTS (
       SELECT 1 FROM incidents c
       JOIN incidents p ON p.id = c.parent_id
       WHERE c.id = $1 AND p.status <> 'resolved'
     )",
  )
  .bind(reopened_id)
  .fetch_one(&mut **tx)
  .await?;
  if !under_open_parent {
    alerts::incident_opened(tx, reopened_id).await?;
  }
  crate::api::status::automation::incident_opened(tx, reopened_id).await?;
  publish(
    &mut **tx,
    input.org_id,
    Some(check.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": reopened_id, "checkId": input.check_id, "reopened": true }),
  )
  .await?;
  Ok(true)
}

async fn try_group_under_parent(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  incident: Uuid,
  title: &str,
  run_id: Uuid,
  policy: &ProjectIncidentPolicy,
) -> anyhow::Result<Option<Uuid>> {
  if policy.incident_grouping_window_seconds <= 0 {
    return Ok(None);
  }
  // Lock the candidate parent row FOR SHARE so a concurrent resolution cannot
  // commit an open child attached to a resolved parent.
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let candidate = sqlx::query_as::<_, GroupingCandidate>(
    "SELECT id, number, title, opened_at, parent_id, status
     FROM incidents
     WHERE project_id = $1
       AND parent_id IS NULL
       AND status IN ('open', 'acknowledged')
       AND id <> $2
       AND opened_at >= $3 - make_interval(secs => $4)
     ORDER BY opened_at ASC, id ASC
     LIMIT 1
     FOR SHARE",
  )
  .bind(check.project_id)
  .bind(incident)
  .bind(policy.now)
  .bind(f64::from(policy.incident_grouping_window_seconds))
  .fetch_optional(&mut **tx)
  .await?;

  let Some(parent) = candidate.as_ref().and_then(|row| {
    select_grouping_parent(
      std::slice::from_ref(row),
      incident,
      policy.now,
      policy.incident_grouping_window_seconds,
    )
  }) else {
    return Ok(None);
  };

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query("UPDATE incidents SET parent_id = $2 WHERE id = $1")
    .bind(incident)
    .bind(parent.id)
    .execute(&mut **tx)
    .await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let child_number = sqlx::query_scalar::<_, i32>("SELECT number FROM incidents WHERE id = $1")
    .bind(incident)
    .fetch_one(&mut **tx)
    .await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query("INSERT INTO incident_events (incident_id, kind, body, run_id) VALUES ($1, 'attached', $2, $3)")
    .bind(incident)
    .bind(format!("Auto-grouped under INC-{} {}", parent.number, parent.title))
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query("INSERT INTO incident_events (incident_id, kind, body, run_id) VALUES ($1, 'child_attached', $2, $3)")
    .bind(parent.id)
    .bind(format!("INC-{child_number} {title}"))
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
  // Parent already pages for the outage; attach child and skip starting a
  // duplicate escalation storm.
  alerts::incident_attached(tx, incident, parent.id).await?;
  publish(
    &mut **tx,
    input.org_id,
    Some(check.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": parent.id, "attachedChildId": incident }),
  )
  .await?;
  Ok(Some(parent.id))
}

/// Opens an incident, reopens a recently resolved one within the project's
/// flapping cooldown, or adds this location to the open one. Returns the id
/// only when this run opened a new incident.
async fn open_or_extend(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  check: &CheckFacts,
  run_id: Uuid,
) -> anyhow::Result<Option<Uuid>> {
  // Serialize per-check incident state transitions (extend / reopen / insert)
  // using a transaction-scoped advisory lock rather than upgrading the check's
  // FOR SHARE lock from `fetch_check_facts` to FOR UPDATE (which would deadlock
  // two concurrent runs for the same check), preventing 23505 races on
  // `incidents_one_open`.
  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('incident-check:' || $1::text, 0))")
    .bind(input.check_id)
    .execute(&mut **tx)
    .await?;

  let existing = sqlx::query!(
    r#"WITH current AS (
         SELECT id, ($3 = ANY(failing_locations)) AS already FROM incidents
         WHERE check_id = $1 AND status <> 'resolved' FOR UPDATE
       )
       UPDATE incidents i SET
         last_run_id = $2,
         failing_locations = CASE WHEN current.already THEN i.failing_locations
                                  ELSE array_append(i.failing_locations, $3) END
       FROM current WHERE i.id = current.id
       RETURNING i.id, current.already AS "already!""#,
    input.check_id,
    run_id,
    input.judged_location(),
  )
  .fetch_optional(&mut **tx)
  .await?;
  if let Some(existing) = existing {
    if !existing.already {
      sqlx::query!(
        "INSERT INTO incident_events (incident_id, kind, body, run_id) VALUES ($1, 'location_failing', $2, $3)",
        existing.id,
        input.report.error.as_deref().unwrap_or(""),
        run_id,
      )
      .execute(&mut **tx)
      .await?;
    }
    return Ok(None);
  }

  // Static SQL with bound parameters; kept non-macro for SQLX_OFFLINE until just prepare.
  let policy = sqlx::query_as::<_, ProjectIncidentPolicy>(
    "SELECT reopen_cooldown_seconds, incident_grouping_window_seconds, now() AS now
     FROM projects WHERE id = $1",
  )
  .bind(check.project_id)
  .fetch_optional(&mut **tx)
  .await?;

  if let Some(policy) = &policy
    && try_reopen_in_cooldown(tx, input, check, run_id, policy).await?
  {
    return Ok(None);
  }

  let title = match &input.report.error {
    Some(error) => format!("{} is failing: {}", check.name, first_line(error, 140)),
    None => format!("{} is failing", check.name),
  };
  let Some(incident) = sqlx::query_scalar!(
    r#"INSERT INTO incidents (org_id, project_id, check_id, status, title, first_run_id, last_run_id, failing_locations,
                              severity)
       SELECT $1, c.project_id, $2, 'open', $3, $4, $4, ARRAY[$5::uuid], $6 FROM checks c WHERE c.id = $2
       ON CONFLICT (check_id) WHERE status <> 'resolved' DO NOTHING
       RETURNING id"#,
    input.org_id,
    input.check_id,
    title,
    run_id,
    input.judged_location(),
    check.severity,
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(None);
  };
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, run_id) VALUES ($1, 'opened', $2, $3)",
    incident,
    input.report.error.as_deref().unwrap_or(""),
    run_id,
  )
  .execute(&mut **tx)
  .await?;

  let grouped_parent = match &policy {
    Some(policy) => try_group_under_parent(tx, input, check, incident, &title, run_id, policy).await?,
    None => None,
  };
  if grouped_parent.is_none() {
    alerts::incident_opened(tx, incident).await?;
  }
  crate::api::status::automation::incident_opened(tx, incident).await?;
  publish(
    &mut **tx,
    input.org_id,
    Some(check.project_id),
    EventKind::IncidentOpened,
    json!({ "incidentId": incident, "checkId": input.check_id, "parentId": grouped_parent }),
  )
  .await?;
  metrics::counter!("ferricheck_incidents_opened_total").increment(1);
  Ok(Some(incident))
}

/// Takes a recovered location off the open incident and resolves it once
/// none is failing. An incident someone opened by hand waits for someone to
/// resolve it.
async fn recover(
  tx: &mut Transaction<'_, Postgres>,
  input: &RunInput,
  project: Uuid,
  run_id: Uuid,
) -> anyhow::Result<Option<Uuid>> {
  let Some(row) = sqlx::query!(
    r#"WITH current AS (
         SELECT id, ($2 = ANY(failing_locations)) AS was_failing FROM incidents
         WHERE check_id = $1 AND status <> 'resolved' FOR UPDATE
       )
       UPDATE incidents i SET
         failing_locations = array_remove(i.failing_locations, $2),
         last_run_id = $3,
         status = CASE WHEN NOT i.manual AND (i.failing_locations = ARRAY[$2::uuid] OR cardinality(i.failing_locations) = 0)
                       THEN 'resolved' ELSE i.status END,
         resolution = CASE WHEN NOT i.manual AND (i.failing_locations = ARRAY[$2::uuid] OR cardinality(i.failing_locations) = 0)
                           THEN 'fixed' ELSE i.resolution END,
         resolved_at = CASE WHEN NOT i.manual AND (i.failing_locations = ARRAY[$2::uuid] OR cardinality(i.failing_locations) = 0)
                            THEN now() ELSE i.resolved_at END
       FROM current WHERE i.id = current.id
       RETURNING i.id, i.status, current.was_failing AS "was_failing!""#,
    input.check_id,
    input.judged_location(),
    run_id,
  )
  .fetch_optional(&mut **tx)
  .await?
  else {
    return Ok(None);
  };
  if row.status != "resolved" {
    // One location of several recovered: say so, since "failing in" changes.
    if row.was_failing {
      sqlx::query!(
        "INSERT INTO incident_events (incident_id, kind, run_id) VALUES ($1, 'location_recovered', $2)",
        row.id,
        run_id,
      )
      .execute(&mut **tx)
      .await?;
      publish(
        &mut **tx,
        input.org_id,
        Some(project),
        EventKind::IncidentUpdated,
        json!({ "incidentId": row.id, "checkId": input.check_id }),
      )
      .await?;
    }
    return Ok(None);
  }
  sqlx::query!(
    "INSERT INTO incident_events (incident_id, kind, body, run_id) VALUES ($1, 'resolved', 'Recovered', $2)",
    row.id,
    run_id,
  )
  .execute(&mut **tx)
  .await?;
  alerts::incident_resolved(tx, row.id).await?;
  crate::api::status::automation::incident_resolved(tx, row.id).await?;
  publish(
    &mut **tx,
    input.org_id,
    Some(project),
    EventKind::IncidentResolved,
    json!({ "incidentId": row.id, "checkId": input.check_id }),
  )
  .await?;
  Ok(Some(row.id))
}

fn first_line(text: &str, max: usize) -> String {
  let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
  if line.chars().count() <= max {
    return line.to_owned();
  }
  let mut cut: String = line.chars().take(max).collect();
  cut.push('…');
  cut
}

#[cfg(test)]
mod tests {
  use chrono::{DateTime, Duration, Utc};
  use uuid::Uuid;

  use super::{GroupingCandidate, first_line, select_grouping_parent, should_reopen_for_cooldown};

  #[test]
  fn titles_take_the_first_meaningful_line() {
    assert_eq!(first_line("\n  boom\nstack", 10), "boom");
    assert_eq!(first_line("abcdef", 3), "abc…");
  }

  #[test]
  fn reopen_cooldown_protects_against_flapping_only_within_window_and_only_for_fixed() {
    let now = DateTime::parse_from_rfc3339("2026-12-08T12:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    assert!(should_reopen_for_cooldown(
      Some(now - Duration::seconds(120)),
      Some("fixed"),
      now,
      300
    ));
    assert!(should_reopen_for_cooldown(
      Some(now - Duration::seconds(300)),
      Some("fixed"),
      now,
      300
    ));
    assert!(!should_reopen_for_cooldown(
      Some(now - Duration::seconds(301)),
      Some("fixed"),
      now,
      300
    ));
    assert!(!should_reopen_for_cooldown(
      Some(now + Duration::seconds(5)),
      Some("fixed"),
      now,
      300
    ));
    assert!(!should_reopen_for_cooldown(None, Some("fixed"), now, 300));
    assert!(!should_reopen_for_cooldown(
      Some(now - Duration::seconds(10)),
      Some("fixed"),
      now,
      0
    ));
    assert!(!should_reopen_for_cooldown(
      Some(now - Duration::seconds(10)),
      Some("fixed"),
      now,
      -60
    ));
    // Manually dismissed incidents must never be auto-reopened.
    assert!(!should_reopen_for_cooldown(
      Some(now - Duration::seconds(10)),
      Some("not_an_incident"),
      now,
      300
    ));
    assert!(!should_reopen_for_cooldown(
      Some(now - Duration::seconds(10)),
      Some("wont_fix"),
      now,
      300
    ));
    assert!(!should_reopen_for_cooldown(
      Some(now - Duration::seconds(10)),
      None,
      now,
      300
    ));
  }

  #[test]
  fn grouping_selects_earliest_open_top_level_parent_in_window() {
    let now = DateTime::parse_from_rfc3339("2026-12-08T12:00:00Z")
      .unwrap()
      .with_timezone(&Utc);
    let self_id = Uuid::from_u128(10);
    let earliest_id = Uuid::from_u128(1);
    let later_id = Uuid::from_u128(2);
    let child_id = Uuid::from_u128(3);
    let resolved_id = Uuid::from_u128(4);
    let old_id = Uuid::from_u128(5);

    let candidates = vec![
      GroupingCandidate {
        id: old_id,
        number: 1,
        title: "Old outage".to_owned(),
        opened_at: now - Duration::seconds(600),
        parent_id: None,
        status: "open".to_owned(),
      },
      GroupingCandidate {
        id: resolved_id,
        number: 2,
        title: "Resolved outage".to_owned(),
        opened_at: now - Duration::seconds(250),
        parent_id: None,
        status: "resolved".to_owned(),
      },
      GroupingCandidate {
        id: child_id,
        number: 3,
        title: "Already attached child".to_owned(),
        opened_at: now - Duration::seconds(240),
        parent_id: Some(earliest_id),
        status: "open".to_owned(),
      },
      GroupingCandidate {
        id: later_id,
        number: 5,
        title: "Second failing check".to_owned(),
        opened_at: now - Duration::seconds(60),
        parent_id: None,
        status: "open".to_owned(),
      },
      GroupingCandidate {
        id: earliest_id,
        number: 4,
        title: "Primary outage".to_owned(),
        opened_at: now - Duration::seconds(180),
        parent_id: None,
        status: "acknowledged".to_owned(),
      },
      GroupingCandidate {
        id: self_id,
        number: 6,
        title: "Self".to_owned(),
        opened_at: now - Duration::seconds(200),
        parent_id: None,
        status: "open".to_owned(),
      },
    ];

    let picked = select_grouping_parent(&candidates, self_id, now, 300).unwrap();
    assert_eq!(picked.id, earliest_id);
    assert_eq!(select_grouping_parent(&candidates, self_id, now, 0), None);
    assert_eq!(select_grouping_parent(&candidates, self_id, now, 30), None);
  }
}
