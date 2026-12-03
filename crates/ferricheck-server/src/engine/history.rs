//! A run's full row is kept for the detail term; past it a check keeps the
//! runs people open (its failures, flaky passes and the runs either side of
//! each change of status) and its hourly rollups, for its organization's
//! retention.
//!
//! `runs` is range-partitioned by week on its id, whose leading 48 bits are
//! when the run was recorded. A week wholly past the detail term is
//! compacted: its kept runs are copied a batch at a time into a table of
//! their own, the rollups of its hours are checked against its runs and
//! completed where they count fewer, and in one short transaction the
//! week's partition is detached and the new table attached in its place, so
//! no reader ever misses a kept run. The detached week's artifacts and test
//! results are then let go a batch at a time and it is dropped. Kept weeks
//! are merged into 28-day partitions once every week of one is kept, and
//! every partition still goes whole at the server's retention
//! (`maintenance::drop_expired_partitions`).
//!
//! Runs recorded before this release wrote no rollup of their unjudged runs
//! or Web Vitals and marked no change of status: [`backfill_step`] fills
//! both, and nothing is compacted until it has.

use std::time::{Duration as Elapsed, Instant};

use chrono::{DateTime, Datelike, Duration, DurationRound, NaiveTime, TimeZone, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::plans::Plan;
use crate::state::AppState;

const WEEK: Duration = Duration::days(7);
/// Weeks made ahead of the current one, so an insert never finds no
/// partition even if maintenance stalls for weeks.
const WEEKS_AHEAD: i32 = 8;
const BLOCK: Duration = Duration::days(28);
/// The ids a batch copies or clears.
const STEP: Duration = Duration::hours(1);
/// How long a swap waits for the queries reading `runs` before it gives up
/// until the next pass.
const LOCK_TIMEOUT: &str = "5s";
const LOCK_NOT_AVAILABLE: &str = "55P03";
const KEPT: &str = "runs_kept_";
/// The kept runs' index, which the parent's carries for every partition
/// made since it existed.
const KEPT_INDEX: &str = "runs_kept";
const KEPT_WHERE: &str = "keep OR status IN ('failed', 'error') OR flaky";

/// The least id of a run recorded at `at`: a version 7 UUID's leading 48
/// bits are its milliseconds.
#[must_use]
pub fn uuid_floor(at: DateTime<Utc>) -> Uuid {
  Uuid::from_u128(u128::try_from(at.timestamp_millis()).unwrap_or(0) << 80)
}

#[must_use]
pub fn uuid_time(id: Uuid) -> DateTime<Utc> {
  let millis = i64::try_from(id.as_u128() >> 80).unwrap_or(0);
  Utc.timestamp_millis_opt(millis).single().unwrap_or_default()
}

/// Monday, 00:00 UTC, of the week `at` falls in.
fn week_start(at: DateTime<Utc>) -> DateTime<Utc> {
  let date = at.date_naive() - Duration::days(i64::from(at.weekday().num_days_from_monday()));
  date.and_time(NaiveTime::MIN).and_utc()
}

/// The 28-day block `at` falls in, counted in whole weeks from a Monday.
fn block_start(at: DateTime<Utc>) -> DateTime<Utc> {
  let epoch = Utc.with_ymd_and_hms(1970, 1, 5, 0, 0, 0).single().unwrap_or_default();
  let blocks = (at - epoch).num_seconds().div_euclid(BLOCK.num_seconds());
  epoch + BLOCK * i32::try_from(blocks).unwrap_or(0)
}

/// A partition of `runs` and the ids it holds, from `starts` to `ends`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
  pub name: String,
  pub starts: DateTime<Utc>,
  pub ends: DateTime<Utc>,
}

impl Partition {
  /// Holds only the runs kept past the detail term.
  #[must_use]
  pub fn kept(&self) -> bool {
    self.name.starts_with(KEPT)
  }
}

/// Partition names go into statements, so only names this module makes
/// (and the monthly ones before them) are acted on.
fn safe(name: &str) -> bool {
  name.starts_with("runs_")
    && name
      .bytes()
      .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn name(prefix: &str, starts: DateTime<Utc>, ends: DateTime<Utc>) -> String {
  format!("{prefix}{}_{}", starts.format("%Y%m%d"), ends.format("%Y%m%d"))
}

/// `FOR VALUES FROM ('…') TO ('…')`, as Postgres prints a range bound.
fn bounds(expression: &str) -> Option<(Uuid, Uuid)> {
  let mut quoted = expression.split('\'').skip(1).step_by(2);
  Some((quoted.next()?.parse().ok()?, quoted.next()?.parse().ok()?))
}

/// The partitions of `runs`, oldest first.
pub async fn partitions<'e, E>(db: E) -> sqlx::Result<Vec<Partition>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let rows = sqlx::query!(
    r#"SELECT c.relname AS "name!", pg_get_expr(c.relpartbound, c.oid) AS "bound!"
       FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
       WHERE i.inhparent = 'runs'::regclass"#
  )
  .fetch_all(db)
  .await?;
  let mut partitions: Vec<Partition> = rows
    .into_iter()
    .filter(|row| safe(&row.name))
    .filter_map(|row| {
      let (from, to) = bounds(&row.bound)?;
      Some(Partition {
        name: row.name,
        starts: uuid_time(from),
        ends: uuid_time(to),
      })
    })
    .collect();
  partitions.sort_by_key(|partition| partition.starts);
  Ok(partitions)
}

/// The stretches of [from, to) no partition covers, cut at week boundaries.
fn gaps(existing: &[Partition], from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
  let mut open = Vec::new();
  let mut cursor = from;
  for partition in existing {
    if partition.ends <= cursor {
      continue;
    }
    if partition.starts >= to {
      break;
    }
    if partition.starts > cursor {
      open.push((cursor, partition.starts));
    }
    cursor = cursor.max(partition.ends);
  }
  if cursor < to {
    open.push((cursor, to));
  }
  let mut weeks = Vec::new();
  for (mut starts, ends) in open {
    while starts < ends {
      let next = (week_start(starts) + WEEK).min(ends);
      weeks.push((starts, next));
      starts = next;
    }
  }
  weeks
}

/// Runs a statement that changes the partitions in a transaction of its
/// own that gives up after [`LOCK_TIMEOUT`]; `false` when it gave up.
async fn ddl(db: &PgPool, statements: &[String]) -> sqlx::Result<bool> {
  let mut tx = db.begin().await?;
  sqlx::query!("SELECT FROM set_config('lock_timeout', $1, true)", LOCK_TIMEOUT)
    .execute(&mut *tx)
    .await?;
  for statement in statements {
    match sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
      .execute(&mut *tx)
      .await
    {
      Ok(_) => {},
      Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(LOCK_NOT_AVAILABLE) => return Ok(false),
      Err(error) => return Err(error),
    }
  }
  tx.commit().await?;
  Ok(true)
}

/// The current week and the next ones always exist. A month made ahead
/// before partitions were weekly gives way to weeks while it is empty.
pub async fn ensure_partitions(state: &AppState) -> anyhow::Result<()> {
  let now = Utc::now();
  let first = week_start(now);
  let horizon = first + WEEK * (WEEKS_AHEAD + 1);
  for ahead in partitions(&state.db).await? {
    if ahead.starts <= now || ahead.ends - ahead.starts <= WEEK {
      continue;
    }
    // The name is one `partitions` read from the catalog and checked.
    let empty: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
      "SELECT NOT EXISTS (SELECT 1 FROM {})",
      ahead.name
    )))
    .fetch_one(&state.db)
    .await?;
    if empty && !ddl(&state.db, &[format!("DROP TABLE IF EXISTS {}", ahead.name)]).await? {
      tracing::warn!(
        partition = ahead.name,
        "a month made ahead is in use; it gives way to weeks next hour"
      );
    }
  }
  let existing = partitions(&state.db).await?;
  for (starts, ends) in gaps(&existing, first, horizon) {
    let table = name("runs_", starts, ends);
    // Built from dates and uuids, so the statement names nothing else.
    let made = ddl(
      &state.db,
      &[format!(
        "CREATE TABLE IF NOT EXISTS {table} PARTITION OF runs FOR VALUES FROM ('{}') TO ('{}')",
        uuid_floor(starts),
        uuid_floor(ends)
      )],
    )
    .await?;
    if !made {
      tracing::warn!(partition = table, "runs is busy; making the week next hour");
    }
  }
  Ok(())
}

/// Whether every run recorded before this release has its rollups and its
/// changes of status: until then readers count the runs themselves and
/// nothing is compacted.
pub async fn backfilled<'e, E>(db: E) -> sqlx::Result<bool>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  Ok(
    sqlx::query_scalar!(r#"SELECT completed_at IS NOT NULL AS "done!" FROM run_history"#)
      .fetch_optional(db)
      .await?
      .unwrap_or(true),
  )
}

/// What one call of [`backfill_step`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backfill {
  /// Every check is done.
  Done,
  /// The hours before this release can still take runs.
  Waiting,
  /// Another replica holds it.
  Busy,
  /// A week of one check was done; there is more.
  More,
}

/// The last run of a location, which the next week's first is compared with.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Seed {
  location: Uuid,
  run: Uuid,
  status: String,
}

/// Backfills one week of one check's runs from before this release, under
/// a lock on `run_history` that one replica at a time holds: the rollups
/// its hours lack, and the runs either side of each change of status at a
/// location. Each call commits where the next starts, so an interrupted
/// backfill resumes there.
pub async fn backfill_step(state: &AppState) -> anyhow::Result<Backfill> {
  let mut tx = state.db.begin().await?;
  crate::allow_long(&mut *tx, "10min").await?;
  let Some(row) = sqlx::query!(
    "SELECT legacy_before, backfill_check, backfill_from, backfill_seed, completed_at FROM run_history
     FOR UPDATE SKIP LOCKED"
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(Backfill::Busy);
  };
  if row.completed_at.is_some() {
    return Ok(Backfill::Done);
  }
  // A run is recorded within minutes of starting; a day on, its hour is closed.
  if Utc::now() < row.legacy_before + Duration::days(1) {
    return Ok(Backfill::Waiting);
  }
  let legacy_before = row.legacy_before;
  let (check, from, seed) = match (row.backfill_check, row.backfill_from) {
    (Some(check), Some(from)) if from < legacy_before => {
      let seed: Vec<Seed> = serde_json::from_value(row.backfill_seed).unwrap_or_default();
      (check, from, seed)
    },
    _ => {
      let next = sqlx::query!(
        r#"SELECT c.id, (SELECT r.id FROM runs r WHERE r.check_id = c.id ORDER BY r.id LIMIT 1) AS "first?"
           FROM checks c WHERE c.id > $1 ORDER BY c.id LIMIT 1"#,
        row.backfill_check.unwrap_or_else(Uuid::nil),
      )
      .fetch_optional(&mut *tx)
      .await?;
      let Some(next) = next else {
        sqlx::query!("UPDATE run_history SET completed_at = now()")
          .execute(&mut *tx)
          .await?;
        tx.commit().await?;
        tracing::info!("run history backfilled");
        return Ok(Backfill::Done);
      };
      let from = next
        .first
        .map_or(legacy_before, |first| hour(uuid_time(first)) - Duration::days(1));
      (next.id, from, Vec::new())
    },
  };
  let to = (from + WEEK).min(legacy_before);
  let seed = if from < to {
    sqlx::query_scalar!(
      r#"SELECT complete_run_rollups($1, $2, $3) AS "completed!""#,
      check,
      from,
      to
    )
    .fetch_one(&mut *tx)
    .await?;
    mark_changes(&mut tx, check, from, to, seed).await?
  } else {
    seed
  };
  sqlx::query!(
    "UPDATE run_history SET backfill_check = $1, backfill_from = $2, backfill_seed = $3",
    check,
    to,
    serde_json::to_value(&seed)?,
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok(Backfill::More)
}

fn hour(at: DateTime<Utc>) -> DateTime<Utc> {
  at.duration_trunc(Duration::hours(1)).unwrap_or(at)
}

/// Keeps each run of `check` recorded in [from, to) whose status differs
/// from the run before it at its location, and that run before it. A
/// platform error says nothing of the target, so it takes no part.
async fn mark_changes(
  tx: &mut Transaction<'_, Postgres>,
  check: Uuid,
  from: DateTime<Utc>,
  to: DateTime<Utc>,
  seed: Vec<Seed>,
) -> sqlx::Result<Vec<Seed>> {
  let (locations, runs, statuses): (Vec<Uuid>, Vec<Uuid>, Vec<String>) = seed
    .into_iter()
    .map(|seed| (seed.location, seed.run, seed.status))
    .fold(
      (Vec::new(), Vec::new(), Vec::new()),
      |(mut l, mut r, mut s), (a, b, c)| {
        l.push(a);
        r.push(b);
        s.push(c);
        (l, r, s)
      },
    );
  let last = sqlx::query!(
    r#"WITH ordered AS (
         SELECT id, location_id, status FROM runs
         WHERE check_id = $1 AND id >= $2 AND id < $3 AND location_id IS NOT NULL
           AND error_cause IS DISTINCT FROM 'platform'
         UNION ALL
         SELECT s.run, s.location, s.status FROM unnest($4::uuid[], $5::uuid[], $6::text[]) AS s(location, run, status)
       ),
       compared AS (
         SELECT id, status, lag(id) OVER w AS before_id, lag(status) OVER w AS before_status
         FROM ordered WINDOW w AS (PARTITION BY location_id ORDER BY id)
       ),
       changed AS (
         SELECT id FROM compared WHERE before_status <> status
         UNION SELECT before_id FROM compared WHERE before_status <> status
       ),
       marked AS (
         UPDATE runs SET keep = true WHERE check_id = $1 AND id IN (SELECT id FROM changed) AND NOT keep RETURNING id
       )
       SELECT DISTINCT ON (location_id) location_id AS "location!", id AS "id!", status AS "status!"
       FROM ordered ORDER BY location_id, id DESC"#,
    check,
    uuid_floor(from),
    uuid_floor(to),
    &locations,
    &runs,
    &statuses,
  )
  .fetch_all(&mut **tx)
  .await?;
  Ok(
    last
      .into_iter()
      .map(|row| Seed {
        location: row.location,
        run: row.id,
        status: row.status,
      })
      .collect(),
  )
}

/// Backfills a week of one check at a time until done, in every replica:
/// whichever holds `run_history` works, the others skip it.
pub async fn run_backfill(state: AppState) {
  let mut tick = tokio::time::interval(Elapsed::from_secs(60));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      biased;
      () = state.shutdown.cancelled() => return,
      _ = tick.tick() => {},
    }
    loop {
      if state.shutdown.is_cancelled() {
        return;
      }
      match backfill_step(&state).await {
        Ok(Backfill::More) => {},
        Ok(_) => break,
        Err(error) => {
          tracing::error!(error = %format!("{error:#}"), "backfilling run history failed");
          break;
        },
      }
    }
  }
}

/// How long the organization of `o` keeps its run history, in SQL: its
/// plan's retention, its own shorter choice, and never past the server's.
/// The plans' retentions come as arrays, since the catalogue is code.
#[must_use]
pub fn retentions() -> (Vec<String>, Vec<i32>) {
  Plan::ALL
    .iter()
    .map(|plan| {
      (
        plan.as_str().to_owned(),
        i32::try_from(plan.limits().retention_days).unwrap_or(i32::MAX),
      )
    })
    .unzip()
}

/// Like [`retentions`], honoring self-hosted unrestricted limits when
/// commercial plans are disabled.
#[must_use]
pub fn retentions_for(state: &AppState) -> (Vec<String>, Vec<i32>) {
  if state.config.plans_active() {
    return retentions();
  }
  let server = i32::try_from(state.config.retention_days).unwrap_or(i32::MAX);
  Plan::ALL.iter().map(|plan| (plan.as_str().to_owned(), server)).unzip()
}

/// A compaction as it stands.
#[derive(Debug, Clone)]
struct Compaction {
  target: String,
  sources: Vec<String>,
  starts: DateTime<Utc>,
  ends: DateTime<Utc>,
  everything: bool,
  verified: bool,
  swapped: bool,
}

/// Plans and works the compactions due, for at most `budget`: each detail
/// week past the detail term becomes its kept runs, and the kept weeks of a
/// block past it become one partition. A server keeping every run for its
/// whole retention compacts nothing, giving up what it had not swapped in
/// yet, and nothing is compacted before the backfill is done. A compaction
/// already swapped in is always finished: its sources are read by nothing.
pub async fn compact(state: &AppState, budget: Elapsed) -> anyhow::Result<()> {
  let deadline = Instant::now() + budget;
  let detail = state.config.detail_days();
  let keeping_all = detail >= state.config.retention_days;
  let swapping = !keeping_all && backfilled(&state.db).await?;
  if keeping_all {
    let unswapped = sqlx::query!("DELETE FROM run_compactions WHERE swapped_at IS NULL RETURNING target, sources")
      .fetch_all(&state.db)
      .await?;
    for compaction in unswapped {
      give_up(state, &compaction.target, &compaction.sources).await?;
    }
  }
  if swapping {
    let now = Utc::now();
    let detail_cutoff = now - Duration::days(i64::from(detail));
    let retention_cutoff = now - Duration::days(i64::from(state.config.retention_days));
    plan(state, detail_cutoff, retention_cutoff).await?;
  }
  let compactions = sqlx::query!(
    r#"SELECT target, swapped_at IS NOT NULL AS "swapped!" FROM run_compactions ORDER BY created_at, target"#
  )
  .fetch_all(&state.db)
  .await?;
  for compaction in compactions {
    if Instant::now() >= deadline || state.shutdown.is_cancelled() {
      break;
    }
    if swapping || compaction.swapped {
      work(state, &compaction.target, Some(deadline)).await?;
    }
  }
  Ok(())
}

/// Undoes a compaction that never swapped in, whose row is gone: its copy
/// is dropped, and its sources, still partitions of `runs`, stop noting
/// their changes.
async fn give_up(state: &AppState, target: &str, sources: &[String]) -> anyhow::Result<()> {
  let mut statements: Vec<String> = sources
    .iter()
    .filter(|source| safe(source))
    .map(|source| format!("DROP TRIGGER IF EXISTS run_compaction_noted ON {source}"))
    .collect();
  if safe(target) {
    statements.push(format!("DROP TABLE IF EXISTS {target}"));
  }
  for statement in statements {
    // A source dropped meanwhile has no trigger left to drop.
    match ddl(&state.db, std::slice::from_ref(&statement)).await {
      Ok(_) => {},
      Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(UNDEFINED_TABLE) => {},
      Err(error) => return Err(error.into()),
    }
  }
  sqlx::query!("DELETE FROM run_compaction_changes WHERE source = ANY($1)", sources)
    .execute(&state.db)
    .await?;
  Ok(())
}

const UNDEFINED_TABLE: &str = "42P01";

async fn plan(state: &AppState, detail_cutoff: DateTime<Utc>, retention_cutoff: DateTime<Utc>) -> anyhow::Result<()> {
  let busy: Vec<String> = sqlx::query_scalar!(r#"SELECT unnest(sources) AS "name!" FROM run_compactions"#)
    .fetch_all(&state.db)
    .await?;
  let all = partitions(&state.db).await?;
  let free = |partition: &&Partition| !busy.contains(&partition.name);
  for week in all
    .iter()
    .filter(free)
    .filter(|p| !p.kept() && p.ends <= detail_cutoff && p.ends > retention_cutoff)
  {
    sqlx::query!(
      "INSERT INTO run_compactions (target, sources, starts_at, ends_at, everything)
       VALUES ($1, $2, $3, $4, false) ON CONFLICT (target) DO NOTHING",
      name(KEPT, week.starts, week.ends),
      &[week.name.clone()],
      week.starts,
      week.ends,
    )
    .execute(&state.db)
    .await?;
  }
  // Kept partitions inside one block, once every week of the block is kept.
  let kept: Vec<&Partition> = all
    .iter()
    .filter(free)
    .filter(|p| p.kept() && p.ends > retention_cutoff)
    .collect();
  let mut index = 0;
  while index < kept.len() {
    let block = block_start(kept[index].starts);
    let within = |partition: &Partition| partition.starts >= block && partition.ends <= block + BLOCK;
    let mut run = vec![kept[index]];
    index += 1;
    while index < kept.len() && kept[index].starts == run[run.len() - 1].ends && within(kept[index]) {
      run.push(kept[index]);
      index += 1;
    }
    let (first, last) = (run[0], run[run.len() - 1]);
    if run.len() < 2 || !within(first) || block + BLOCK > detail_cutoff {
      continue;
    }
    let sources: Vec<String> = run.iter().map(|p| p.name.clone()).collect();
    sqlx::query!(
      "INSERT INTO run_compactions (target, sources, starts_at, ends_at, everything)
       VALUES ($1, $2, $3, $4, true) ON CONFLICT (target) DO NOTHING",
      name(KEPT, first.starts, last.ends),
      &sources,
      first.starts,
      last.ends,
    )
    .execute(&state.db)
    .await?;
  }
  Ok(())
}

async fn load(db: &PgPool, target: &str) -> sqlx::Result<Option<Compaction>> {
  Ok(
    sqlx::query!(
      "SELECT target, sources, starts_at, ends_at, everything, verified_at, swapped_at FROM run_compactions
       WHERE target = $1",
      target
    )
    .fetch_optional(db)
    .await?
    .filter(|row| safe(&row.target) && row.sources.iter().all(|source| safe(source)))
    .map(|row| Compaction {
      target: row.target,
      sources: row.sources,
      starts: row.starts_at,
      ends: row.ends_at,
      everything: row.everything,
      verified: row.verified_at.is_some(),
      swapped: row.swapped_at.is_some(),
    }),
  )
}

/// Whether `deadline`, if any, has passed.
fn late(deadline: Option<Instant>) -> bool {
  deadline.is_some_and(|deadline| Instant::now() >= deadline)
}

async fn work(state: &AppState, target: &str, deadline: Option<Instant>) -> anyhow::Result<()> {
  let Some(compaction) = load(&state.db, target).await? else {
    return Ok(());
  };
  if !compaction.swapped {
    if !prepare(state, &compaction).await? {
      tracing::warn!(
        target = compaction.target,
        "runs is busy; preparing the compaction next hour"
      );
      return Ok(());
    }
    loop {
      if late(deadline) || state.shutdown.is_cancelled() {
        return Ok(());
      }
      match copy(state, &compaction).await? {
        Batch::More => {},
        Batch::Done => break,
        Batch::Busy => return Ok(()),
      }
    }
    if !compaction.everything && !compaction.verified {
      verify(state, &compaction).await?;
    }
    // Counted, the copy is joined to its sources run by run in the swap,
    // which then holds their writes for as long as that takes and no more.
    sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {}", compaction.target)))
      .execute(&state.db)
      .await?;
    if !swap(state, &compaction).await? {
      return Ok(());
    }
  }
  finish(state, &compaction, deadline).await?;
  Ok(())
}

/// Clears a swapped compaction's detached sources and drops them, by
/// `deadline` if one is given; `true` once nothing of it is left.
async fn finish(state: &AppState, compaction: &Compaction, deadline: Option<Instant>) -> anyhow::Result<bool> {
  loop {
    if late(deadline) || state.shutdown.is_cancelled() {
      return Ok(false);
    }
    match clear(state, compaction).await? {
      Batch::More => {},
      Batch::Done => break,
      Batch::Busy => return Ok(false),
    }
  }
  let statements: Vec<String> = compaction
    .sources
    .iter()
    .map(|source| format!("DROP TABLE IF EXISTS {source}"))
    .collect();
  if !ddl(&state.db, &statements).await? {
    return Ok(false);
  }
  sqlx::query!("DELETE FROM run_compactions WHERE target = $1", compaction.target)
    .execute(&state.db)
    .await?;
  sqlx::query!(
    "DELETE FROM run_compaction_changes WHERE source = ANY($1)",
    &compaction.sources
  )
  .execute(&state.db)
  .await?;
  tracing::info!(
    target = compaction.target,
    sources = ?compaction.sources,
    "compacted runs"
  );
  Ok(true)
}

/// The target table, shaped and indexed as a partition of `runs` with a
/// constraint matching its range, so attaching it neither builds an index
/// nor scans it; each source's kept runs indexed, as partitions made
/// before the index were not; and each source noting what changes in it.
/// `false` when a table stayed busy past the lock timeout.
async fn prepare(state: &AppState, compaction: &Compaction) -> anyhow::Result<bool> {
  let target = &compaction.target;
  let ranged: bool = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = $1) AS "e!""#,
    format!("{target}_range")
  )
  .fetch_one(&state.db)
  .await?;
  let mut statements = vec![format!(
    "CREATE TABLE IF NOT EXISTS {target} (LIKE runs INCLUDING DEFAULTS INCLUDING CONSTRAINTS)"
  )];
  if !ranged {
    statements.push(format!(
      "ALTER TABLE {target} ADD CONSTRAINT {target}_range CHECK (id >= '{}' AND id < '{}')",
      uuid_floor(compaction.starts),
      uuid_floor(compaction.ends)
    ));
  }
  let indexes = sqlx::query!(
    r#"SELECT c.relname AS "name!", pg_get_indexdef(x.indexrelid) AS "definition!", x.indisprimary AS "primary!"
       FROM pg_index x JOIN pg_class c ON c.oid = x.indexrelid WHERE x.indrelid = 'runs'::regclass"#
  )
  .fetch_all(&state.db)
  .await?;
  for index in indexes {
    let own = format!("{target}_{}", index.name.trim_start_matches("runs_"));
    if index.primary {
      let exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = $1) AS "e!""#,
        own
      )
      .fetch_one(&state.db)
      .await?;
      if !exists {
        statements.push(format!("ALTER TABLE {target} ADD CONSTRAINT {own} PRIMARY KEY (id)"));
      }
    } else if let Some(definition) = on_table(&index.definition, &index.name, &own, target) {
      statements.push(definition);
    }
  }
  if !ddl(&state.db, &statements).await? {
    return Ok(false);
  }
  if !compaction.everything {
    for source in &compaction.sources {
      index_kept(state, source).await?;
    }
  }
  // Before anything is copied, each source notes the runs that change or
  // go from then on, for the swap to bring up to date.
  for source in &compaction.sources {
    let noted: bool = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid = to_regclass($1) AND tgname = 'run_compaction_noted')
         AS "e!""#,
      source
    )
    .fetch_one(&state.db)
    .await?;
    if !noted
      && !ddl(
        &state.db,
        &[format!(
          "CREATE TRIGGER run_compaction_noted AFTER UPDATE OR DELETE ON {source}
           FOR EACH ROW EXECUTE FUNCTION note_run_change()"
        )],
      )
      .await?
    {
      return Ok(false);
    }
  }
  Ok(true)
}

/// `CREATE INDEX runs_x ON ONLY public.runs USING …` as the same index of
/// `table`, named `own`.
fn on_table(definition: &str, parent_name: &str, own: &str, table: &str) -> Option<String> {
  let (head, tail) = definition.split_once(" ON ONLY ")?;
  let (_, using) = tail.split_once(" USING ")?;
  let head = head.strip_suffix(parent_name)?;
  Some(format!("{head}IF NOT EXISTS {own} ON {table} USING {using}"))
}

/// Gives a partition made before the kept runs' index its share of it,
/// built without blocking the partition's writes.
async fn index_kept(state: &AppState, source: &str) -> anyhow::Result<()> {
  let index = format!("{source}_kept");
  let built = sqlx::query!(
    r#"SELECT x.indisvalid AS "valid!",
              EXISTS (SELECT 1 FROM pg_inherits i WHERE i.inhrelid = x.indexrelid) AS "attached!"
       FROM pg_index x JOIN pg_class c ON c.oid = x.indexrelid
       WHERE x.indrelid = to_regclass($1) AND pg_get_expr(x.indpred, x.indrelid) IS NOT NULL
         AND x.indnatts = 1"#,
    source
  )
  .fetch_optional(&state.db)
  .await?;
  if let Some(built) = &built
    && built.valid
    && built.attached
  {
    return Ok(());
  }
  let mut connection = state.db.acquire().await?;
  if built.as_ref().is_some_and(|built| !built.valid) {
    // A build that failed part way leaves an invalid index behind.
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "DROP INDEX CONCURRENTLY IF EXISTS {index}"
    )))
    .execute(&mut *connection)
    .await?;
  }
  // A concurrent build takes as long as the partition is large, and cannot
  // run in a transaction, so the connection waits for it for as long.
  sqlx::query("SET statement_timeout = 0")
    .execute(&mut *connection)
    .await?;
  let made = sqlx::query(sqlx::AssertSqlSafe(format!(
    "CREATE INDEX CONCURRENTLY IF NOT EXISTS {index} ON {source} (id) WHERE {KEPT_WHERE}"
  )))
  .execute(&mut *connection)
  .await;
  sqlx::query("RESET statement_timeout").execute(&mut *connection).await?;
  made?;
  drop(connection);
  ddl(
    &state.db,
    &[format!("ALTER INDEX {KEPT_INDEX} ATTACH PARTITION {index}")],
  )
  .await?;
  Ok(())
}

enum Batch {
  More,
  Done,
  Busy,
}

/// The kept runs of a week, as SQL over `r` (the run) and `o` (its
/// organization): failures but the platform's, flaky passes and the runs
/// either side of a change of status, of an organization that keeps its
/// history past the detail term. `$3` and `$4` are the plans' retentions,
/// `$5` the server's retention and `$6` the detail term.
const KEPT_RUNS: &str = "(r.keep OR r.status IN ('failed', 'error') OR r.flaky)
  AND (r.keep OR r.flaky OR r.status = 'failed' OR r.error_cause IS DISTINCT FROM 'platform')
  AND least(coalesce((SELECT p.days FROM unnest($3::text[], $4::int[]) AS p(plan, days) WHERE p.plan = o.plan),
                     (SELECT p.days FROM unnest($3::text[], $4::int[]) AS p(plan, days) WHERE p.plan = 'free')),
            coalesce(o.run_retention_days, 2147483647), $5) > $6";

/// Copies the next hour of a compaction's runs into its target.
async fn copy(state: &AppState, compaction: &Compaction) -> anyhow::Result<Batch> {
  let mut tx = state.db.begin().await?;
  let Some(row) = sqlx::query!(
    "SELECT copied_to FROM run_compactions WHERE target = $1 AND swapped_at IS NULL FOR UPDATE SKIP LOCKED",
    compaction.target
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(Batch::Busy);
  };
  let end = uuid_floor(compaction.ends);
  let from = row.copied_to.unwrap_or_else(|| uuid_floor(compaction.starts));
  if from >= end {
    return Ok(Batch::Done);
  }
  let to = uuid_floor(uuid_time(from) + STEP).min(end);
  let (plans, days) = retentions_for(state);
  for source in &compaction.sources {
    let statement = if compaction.everything {
      format!(
        "INSERT INTO {} SELECT r.* FROM {source} r WHERE r.id >= $1 AND r.id < $2 ON CONFLICT (id) DO NOTHING",
        compaction.target
      )
    } else {
      format!(
        "INSERT INTO {} SELECT r.* FROM {source} r JOIN organizations o ON o.id = r.org_id
         WHERE r.id >= $1 AND r.id < $2 AND {KEPT_RUNS} ON CONFLICT (id) DO NOTHING",
        compaction.target
      )
    };
    let query = sqlx::query(sqlx::AssertSqlSafe(statement)).bind(from).bind(to);
    let query = if compaction.everything {
      query
    } else {
      query
        .bind(&plans)
        .bind(&days)
        .bind(i32::try_from(state.config.retention_days).unwrap_or(i32::MAX))
        .bind(i32::try_from(state.config.detail_days()).unwrap_or(i32::MAX))
    };
    query.execute(&mut *tx).await?;
  }
  sqlx::query!(
    "UPDATE run_compactions SET copied_to = $2 WHERE target = $1",
    compaction.target,
    to
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok(Batch::More)
}

/// Completes the rollups of the week's hours from its runs, before any of
/// them goes. Rollups are written with the run they count, so a shortfall
/// is a run recorded by code that wrote none; it is counted and repaired.
async fn verify(state: &AppState, compaction: &Compaction) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  crate::allow_long(&mut *tx, "30min").await?;
  let completed = sqlx::query_scalar!(
    r#"SELECT complete_run_rollups(NULL, $1, $2) AS "completed!""#,
    compaction.starts,
    compaction.ends,
  )
  .fetch_one(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE run_compactions SET verified_at = clock_timestamp() WHERE target = $1",
    compaction.target
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  if completed > 0 {
    tracing::warn!(
      target = compaction.target,
      completed,
      "rollups counted fewer runs than the runs themselves; completed them before compacting"
    );
    metrics::counter!("ferricheck_run_rollups_completed_total").increment(u64::try_from(completed).unwrap_or(0));
  }
  Ok(())
}

/// Pre-lock state captured right before acquiring `ACCESS EXCLUSIVE` on
/// `runs`: each source partition's highest id already synced into `target`,
/// and a fingerprint of organization retention policies so the lock phase
/// only inspects rows created after the watermark or recorded in
/// `run_compaction_changes`.
struct SwapWatermark {
  sources: Vec<(String, Uuid)>,
  retention_fingerprint: String,
}

async fn retention_fingerprint<'e, E>(executor: E) -> sqlx::Result<String>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  // Static SQL with no user input: hashes each organization's retention inputs
  // so `swap_in` detects any policy change between pre-lock catchup and lock.
  sqlx::query_scalar(
    "SELECT md5(coalesce(string_agg(id::text || ':' || plan || ':' || coalesce(run_retention_days::text, ''), ',' ORDER BY id), ''))
     FROM organizations",
  )
  .fetch_one(executor)
  .await
}

/// Reconciles `target` with `sources` BEFORE taking `ACCESS EXCLUSIVE` on
/// `runs`, returning per-source watermarks so the subsequent lock phase only
/// copies rows created after the watermark or modified via `run_compaction_changes`.
/// Returns `Ok(None)` if another replica holds the compaction or already swapped it.
async fn sync_before_swap(state: &AppState, compaction: &Compaction) -> sqlx::Result<Option<SwapWatermark>> {
  let target = &compaction.target;
  let (plans, days) = retentions_for(state);
  let mut tx = state.db.begin().await?;
  let held = sqlx::query_scalar!(
    "SELECT target FROM run_compactions WHERE target = $1 AND swapped_at IS NULL FOR UPDATE SKIP LOCKED",
    compaction.target
  )
  .fetch_optional(&mut *tx)
  .await?;
  if held.is_none() {
    return Ok(None);
  }
  let retention_fingerprint = retention_fingerprint(&mut *tx).await?;
  let mut watermarks = Vec::with_capacity(compaction.sources.len());
  for source in &compaction.sources {
    // Source name comes from `load` which validated it with `safe()`.
    // PostgreSQL has no `max(uuid)` aggregate; an index-only descending scan
    // on the primary key retrieves the highest UUIDv7 in O(1).
    let max_id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
      "SELECT id FROM {source} ORDER BY id DESC LIMIT 1"
    )))
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_else(Uuid::nil);
    watermarks.push((source.clone(), max_id));
  }
  sqlx::query(sqlx::AssertSqlSafe(format!(
    "DELETE FROM {target} t USING run_compaction_changes c WHERE c.source = ANY($1) AND c.id = t.id"
  )))
  .bind(&compaction.sources)
  .execute(&mut *tx)
  .await?;
  if !compaction.everything {
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "DELETE FROM {target} r USING organizations o
       WHERE o.id = r.org_id AND r.id >= $1 AND r.id < $2 AND NOT ({KEPT_RUNS})"
    )))
    .bind(uuid_floor(compaction.starts))
    .bind(uuid_floor(compaction.ends))
    .bind(&plans)
    .bind(&days)
    .bind(i32::try_from(state.config.retention_days).unwrap_or(i32::MAX))
    .bind(i32::try_from(state.config.detail_days()).unwrap_or(i32::MAX))
    .execute(&mut *tx)
    .await?;
  }
  for (source, max_id) in &watermarks {
    if compaction.everything {
      sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {target} SELECT r.* FROM {source} r
         WHERE r.id <= $1 AND NOT EXISTS (SELECT 1 FROM {target} t WHERE t.id = r.id)
         ON CONFLICT (id) DO NOTHING"
      )))
      .bind(max_id)
      .execute(&mut *tx)
      .await?;
    } else {
      sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {target} SELECT r.* FROM {source} r JOIN organizations o ON o.id = r.org_id
         WHERE r.id >= $1 AND r.id < $2 AND r.id <= $7 AND {KEPT_RUNS}
           AND NOT EXISTS (SELECT 1 FROM {target} t WHERE t.id = r.id)
         ON CONFLICT (id) DO NOTHING"
      )))
      .bind(uuid_floor(compaction.starts))
      .bind(uuid_floor(compaction.ends))
      .bind(&plans)
      .bind(&days)
      .bind(i32::try_from(state.config.retention_days).unwrap_or(i32::MAX))
      .bind(i32::try_from(state.config.detail_days()).unwrap_or(i32::MAX))
      .bind(max_id)
      .execute(&mut *tx)
      .await?;
    }
  }
  tx.commit().await?;
  Ok(Some(SwapWatermark {
    sources: watermarks,
    retention_fingerprint,
  }))
}

/// Puts the target in the sources' place in one transaction: first reconciles
/// the target outside any lock on `runs`, then under an `ACCESS EXCLUSIVE`
/// lock on `runs` applies only deltas after the pre-lock watermark and
/// `run_compaction_changes`, detaches the sources and attaches the target.
/// `false` when `runs` stayed busy past the lock timeout, for the next pass
/// to retry.
async fn swap(state: &AppState, compaction: &Compaction) -> anyhow::Result<bool> {
  let Some(watermark) = sync_before_swap(state, compaction).await? else {
    return Ok(false);
  };
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT FROM set_config('lock_timeout', $1, true)", LOCK_TIMEOUT)
    .execute(&mut *tx)
    .await?;
  let held = sqlx::query_scalar!(
    "SELECT target FROM run_compactions WHERE target = $1 AND swapped_at IS NULL FOR UPDATE SKIP LOCKED",
    compaction.target
  )
  .fetch_optional(&mut *tx)
  .await?;
  if held.is_none() {
    return Ok(false);
  }
  match swap_in(state, &mut tx, compaction, &watermark).await {
    Ok(()) => {
      tx.commit().await?;
      Ok(true)
    },
    Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(LOCK_NOT_AVAILABLE) => {
      tracing::warn!(
        target = compaction.target,
        "runs is busy; swapping in the kept runs next hour"
      );
      Ok(false)
    },
    Err(error) => Err(error.into()),
  }
}

async fn swap_in(
  state: &AppState,
  tx: &mut Transaction<'_, Postgres>,
  compaction: &Compaction,
  watermark: &SwapWatermark,
) -> sqlx::Result<()> {
  let target = &compaction.target;
  let (plans, days) = retentions_for(state);
  // Every writer to runs locks the table before its partitions, so the swap
  // takes the one lock it needs, on the table, before anything else: held
  // from here, no run of a source changes or goes until they are detached.
  sqlx::query("LOCK TABLE runs IN ACCESS EXCLUSIVE MODE")
    .execute(&mut **tx)
    .await?;
  // Remove any rows updated or deleted in a source (captured by the trigger)
  // so deleted rows stay out and updated rows are re-copied below via PK lookup.
  sqlx::query(sqlx::AssertSqlSafe(format!(
    "DELETE FROM {target} t USING run_compaction_changes c WHERE c.source = ANY($1) AND c.id = t.id"
  )))
  .bind(&compaction.sources)
  .execute(&mut **tx)
  .await?;
  let retention_changed =
    !compaction.everything && retention_fingerprint(&mut **tx).await? != watermark.retention_fingerprint;
  if retention_changed {
    // Rare: an organization changed its plan or run_retention_days between
    // `sync_before_swap` and taking the lock.
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "DELETE FROM {target} r USING organizations o
       WHERE o.id = r.org_id AND r.id >= $1 AND r.id < $2 AND NOT ({KEPT_RUNS})"
    )))
    .bind(uuid_floor(compaction.starts))
    .bind(uuid_floor(compaction.ends))
    .bind(&plans)
    .bind(&days)
    .bind(i32::try_from(state.config.retention_days).unwrap_or(i32::MAX))
    .bind(i32::try_from(state.config.detail_days()).unwrap_or(i32::MAX))
    .execute(&mut **tx)
    .await?;
  }
  for (source, max_id) in &watermark.sources {
    if compaction.everything {
      // Only copy rows created after the pre-lock watermark or mutated via trigger.
      sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {target} SELECT r.* FROM {source} r
         WHERE r.id > $1 OR r.id IN (SELECT c.id FROM run_compaction_changes c WHERE c.source = $2)
         ON CONFLICT (id) DO NOTHING"
      )))
      .bind(max_id)
      .bind(source)
      .execute(&mut **tx)
      .await?;
    } else if retention_changed {
      sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {target} SELECT r.* FROM {source} r JOIN organizations o ON o.id = r.org_id
         WHERE r.id >= $1 AND r.id < $2 AND {KEPT_RUNS}
           AND NOT EXISTS (SELECT 1 FROM {target} t WHERE t.id = r.id)
         ON CONFLICT (id) DO NOTHING"
      )))
      .bind(uuid_floor(compaction.starts))
      .bind(uuid_floor(compaction.ends))
      .bind(&plans)
      .bind(&days)
      .bind(i32::try_from(state.config.retention_days).unwrap_or(i32::MAX))
      .bind(i32::try_from(state.config.detail_days()).unwrap_or(i32::MAX))
      .execute(&mut **tx)
      .await?;
    } else {
      // Fast path under lock: only rows created after the pre-lock watermark
      // or explicitly flagged in `run_compaction_changes`.
      sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {target} SELECT r.* FROM {source} r JOIN organizations o ON o.id = r.org_id
         WHERE r.id >= $1 AND r.id < $2
           AND (r.id > $7 OR r.id IN (SELECT c.id FROM run_compaction_changes c WHERE c.source = $8))
           AND {KEPT_RUNS}
         ON CONFLICT (id) DO NOTHING"
      )))
      .bind(uuid_floor(compaction.starts))
      .bind(uuid_floor(compaction.ends))
      .bind(&plans)
      .bind(&days)
      .bind(i32::try_from(state.config.retention_days).unwrap_or(i32::MAX))
      .bind(i32::try_from(state.config.detail_days()).unwrap_or(i32::MAX))
      .bind(max_id)
      .bind(source)
      .execute(&mut **tx)
      .await?;
    }
  }
  for source in &compaction.sources {
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "ALTER TABLE runs DETACH PARTITION {source}"
    )))
    .execute(&mut **tx)
    .await?;
  }
  sqlx::query(sqlx::AssertSqlSafe(format!(
    "ALTER TABLE runs ATTACH PARTITION {target} FOR VALUES FROM ('{}') TO ('{}')",
    uuid_floor(compaction.starts),
    uuid_floor(compaction.ends)
  )))
  .execute(&mut **tx)
  .await?;
  sqlx::query!(
    "UPDATE run_compactions SET swapped_at = clock_timestamp() WHERE target = $1",
    compaction.target
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Lets go of the next hour of a detached week's runs that were not kept:
/// their artifacts are queued for deletion from the store and their test
/// results deleted. Kept runs took theirs with them.
async fn clear(state: &AppState, compaction: &Compaction) -> anyhow::Result<Batch> {
  if compaction.everything {
    return Ok(Batch::Done);
  }
  let mut tx = state.db.begin().await?;
  let Some(row) = sqlx::query!(
    "SELECT cleared_to FROM run_compactions WHERE target = $1 AND swapped_at IS NOT NULL FOR UPDATE SKIP LOCKED",
    compaction.target
  )
  .fetch_optional(&mut *tx)
  .await?
  else {
    return Ok(Batch::Busy);
  };
  let end = uuid_floor(compaction.ends);
  let from = row.cleared_to.unwrap_or_else(|| uuid_floor(compaction.starts));
  if from >= end {
    return Ok(Batch::Done);
  }
  let to = uuid_floor(uuid_time(from) + STEP).min(end);
  let target = &compaction.target;
  for source in &compaction.sources {
    let detached: bool = sqlx::query_scalar!(r#"SELECT to_regclass($1) IS NOT NULL AS "e!""#, source)
      .fetch_one(&mut *tx)
      .await?;
    if !detached {
      continue;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "INSERT INTO artifact_expiry (key, expires_at)
       SELECT DISTINCT a->>'key', now() FROM {source} r, jsonb_array_elements(r.artifacts) AS a
       WHERE r.id >= $1 AND r.id < $2 AND a ? 'key' AND NOT EXISTS (SELECT 1 FROM {target} k WHERE k.id = r.id)
       ON CONFLICT (key) DO UPDATE SET expires_at = least(artifact_expiry.expires_at, now())"
    )))
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await?;
  }
  sqlx::query(sqlx::AssertSqlSafe(format!(
    "DELETE FROM test_results t WHERE t.run_id >= $1 AND t.run_id < $2
       AND NOT EXISTS (SELECT 1 FROM {target} k WHERE k.id = t.run_id)"
  )))
  .bind(from)
  .bind(to)
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "UPDATE run_compactions SET cleared_to = $2 WHERE target = $1",
    compaction.target,
    to
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok(Batch::More)
}

/// Settles the compactions a partition being dropped at the retention takes
/// part in, before it goes: one not yet swapped in is given up with
/// whatever it had copied, and one that swapped the partition in is
/// finished, so its detached sources let go of their runs' artifacts and
/// results and are dropped rather than left behind. `false` when a source
/// could not be dropped yet, for the next pass.
pub async fn retire(state: &AppState, partition: &str) -> anyhow::Result<bool> {
  let unswapped = sqlx::query!(
    "DELETE FROM run_compactions WHERE $1 = ANY(sources) AND swapped_at IS NULL RETURNING target, sources",
    partition
  )
  .fetch_all(&state.db)
  .await?;
  for compaction in unswapped {
    give_up(state, &compaction.target, &compaction.sources).await?;
  }
  sqlx::query!("DELETE FROM run_compaction_changes WHERE source = $1", partition)
    .execute(&state.db)
    .await?;
  let swapped = sqlx::query_scalar!(
    "SELECT target FROM run_compactions WHERE target = $1 AND swapped_at IS NOT NULL",
    partition
  )
  .fetch_optional(&state.db)
  .await?;
  match swapped {
    Some(target) => match load(&state.db, &target).await? {
      Some(compaction) => finish(state, &compaction, None).await,
      None => Ok(true),
    },
    None => Ok(true),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
  }

  #[test]
  fn ids_and_times_round_trip_to_the_millisecond() {
    let now = at("2026-11-19T15:04:05.678Z");
    assert_eq!(uuid_time(uuid_floor(now)), now);
    assert!(Uuid::now_v7() > uuid_floor(Utc::now() - Duration::seconds(1)));
  }

  #[test]
  fn weeks_start_on_monday_and_blocks_hold_four() {
    assert_eq!(week_start(at("2026-11-19T15:00:00Z")), at("2026-11-16T00:00:00Z"));
    assert_eq!(week_start(at("2026-11-16T00:00:00Z")), at("2026-11-16T00:00:00Z"));
    let block = block_start(at("2026-11-19T00:00:00Z"));
    assert_eq!(block.weekday(), chrono::Weekday::Mon);
    assert!(block <= at("2026-11-19T00:00:00Z") && at("2026-11-19T00:00:00Z") < block + BLOCK);
    assert_eq!(block_start(block + BLOCK - Duration::seconds(1)), block);
  }

  #[test]
  fn gaps_are_cut_into_weeks_around_what_exists() {
    let month = Partition {
      name: "runs_2026_11".to_owned(),
      starts: at("2026-11-01T00:00:00Z"),
      ends: at("2026-12-01T00:00:00Z"),
    };
    let found = gaps(&[month], at("2026-11-16T00:00:00Z"), at("2026-12-14T00:00:00Z"));
    assert_eq!(
      found,
      [
        (at("2026-12-01T00:00:00Z"), at("2026-12-07T00:00:00Z")),
        (at("2026-12-07T00:00:00Z"), at("2026-12-14T00:00:00Z")),
      ]
    );
  }

  #[test]
  fn reads_a_range_bound_and_rebuilds_an_index_for_a_table() {
    let (from, to) =
      bounds("FOR VALUES FROM ('01a0f4c2-c400-0000-0000-000000000000') TO ('01a19467-e800-0000-0000-000000000000')")
        .unwrap();
    assert!(from < to);
    assert_eq!(
      on_table(
        "CREATE INDEX runs_check ON ONLY public.runs USING btree (check_id, id DESC)",
        "runs_check",
        "runs_kept_x_check",
        "runs_kept_x"
      )
      .as_deref(),
      Some("CREATE INDEX IF NOT EXISTS runs_kept_x_check ON runs_kept_x USING btree (check_id, id DESC)")
    );
    assert!(!safe("runs; DROP TABLE users"));
    assert!(safe("runs_kept_20261116_20261123"));
  }
}
