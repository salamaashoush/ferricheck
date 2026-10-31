//! A replica killed mid-run, then a runner: sessions and tunnels move to
//! the replica left, units redeliver, and no result is lost.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde_json::{Value, json};

use crate::Args;
use crate::api::Org;
use crate::stack::Stack;

/// Tests in the run, how long each takes, and the sessions held through it.
const TESTS: usize = 1200;
const TEST_MILLIS: u64 = 400;
const SESSIONS: usize = 4;

/// The replicas holding each of the sessions' runner sockets.
async fn holders(pool: &sqlx::PgPool, ids: &[String]) -> anyhow::Result<Vec<Option<String>>> {
  let ids: Vec<uuid::Uuid> = ids.iter().map(|id| id.parse()).collect::<Result<_, _>>()?;
  let rows = sqlx::query!(
    "SELECT relay_url FROM browser_sessions WHERE id = ANY($1) ORDER BY id",
    &ids
  )
  .fetch_all(pool)
  .await?;
  Ok(rows.into_iter().map(|row| row.relay_url).collect())
}

/// How long after the kill every session's runner socket was held by the
/// replica left, reconnected through the balancer.
async fn sessions_moved(
  pool: &sqlx::PgPool,
  ids: &[String],
  survivor: &str,
  killed_at: Instant,
) -> anyhow::Result<Duration> {
  loop {
    let held = holders(pool, ids).await?;
    if held
      .iter()
      .all(|url| url.as_deref().is_some_and(|u| survivor.starts_with(u)))
    {
      return Ok(killed_at.elapsed());
    }
    anyhow::ensure!(
      killed_at.elapsed() < Duration::from_mins(2),
      "sessions still on the dead replica: {held:?}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

/// Results the run has, by number: one per test once it is over.
async fn progress(org: &Org, run: &str) -> anyhow::Result<(i64, String)> {
  let summary = org
    .get(&org.in_project(&format!("suite-runs/{run}")))
    .await?
    .ok("run")?;
  let counts = &summary["counts"];
  let done = counts["total"].as_i64().unwrap_or(0) - counts["pending"].as_i64().unwrap_or(0);
  Ok((done, summary["status"].as_str().unwrap_or_default().to_owned()))
}

async fn wait_for_share(org: &Org, run: &str, percent: i64) -> anyhow::Result<()> {
  let deadline = Instant::now() + Duration::from_mins(10);
  loop {
    let (done, status) = progress(org, run).await?;
    anyhow::ensure!(status == "running", "the run ended early: {status}");
    if done * 100 >= percent * i64::try_from(TESTS)? {
      return Ok(());
    }
    anyhow::ensure!(Instant::now() < deadline, "the run stalled at {done} results");
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
}

pub async fn run(_args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  let balanced = stack.url();
  let org = Org::create(&balanced, "Failover", stack.database_url(), "enterprise").await?;
  let pool = sqlx::PgPool::connect(stack.database_url()).await?;
  let (location, slug, tokens) = org.location("failover pool", 4).await?;
  let mut runners = Vec::new();
  for (n, token) in tokens.iter().enumerate() {
    runners.push(stack.runner(&format!("failover-{n}"), token, 8, 4)?);
  }
  org.wait_runners(&location, 4).await?;

  let page = format!("http://{}/", crate::monitors::target().await?);
  let mut sessions = Vec::new();
  for n in 0..SESSIONS {
    let opened = crate::sessions::open(&org, &location, &format!("held {n}"), &page).await?;
    crate::sessions::active(&org, &opened.id).await?;
    sessions.push(opened);
  }
  let ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
  let held_before = holders(&pool, &ids).await?;

  let echo = crate::tunnel::echo_server().await?;
  let worker = crate::tunnel::set_up(stack, &org, "failover", &[echo], &balanced, &balanced).await?;

  let suite = stack.path("suites/failover");
  crate::suite::write_suite(&suite, TESTS, TEST_MILLIS, 0)?;
  let (run, _) = crate::suite::ship(stack, &org, &suite, &slug, &[]).await?;
  let since = Instant::now();

  wait_for_share(&org, &run, 30).await?;
  let first = stack.replicas[0].url().to_string();
  let killed_at = Instant::now();
  stack.kill_replica(0).await;
  println!("  killed the replica on {first}");

  let moved = sessions_moved(&pool, &ids, stack.replicas[1].url().as_ref(), killed_at).await?;
  let mut relayed = Vec::new();
  for session in &sessions {
    let (mut socket, _) = crate::sessions::connect(
      stack.replicas[1].port,
      &format!("{}/projects/{}", org.slug, org.project),
      &session.id,
      &session.token,
    )
    .await?;
    relayed.push(crate::sessions::round_trip(&mut socket, 1).await?);
  }
  // A connection through the tunnel opens again once its agent and the
  // job's socket have reconnected.
  let tunnel_back = loop {
    if crate::tunnel::through(worker.proxy.settings(), echo).await.is_ok() {
      break killed_at.elapsed();
    }
    anyhow::ensure!(
      killed_at.elapsed() < Duration::from_mins(2),
      "the tunnel never came back"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
  };

  wait_for_share(&org, &run, 50).await?;
  let runner_killed_at = since.elapsed();
  stack.process(runners[0]).kill().await;
  println!("  killed runner failover-0");

  let (finished, _) = crate::suite::follow(&org, &run, Instant::now(), Duration::from_mins(20)).await?;
  let took = since.elapsed();
  let detail = org
    .get(&org.in_project(&format!("suite-runs/{run}")))
    .await?
    .ok("run")?;
  let units = detail["units"].as_array().cloned().unwrap_or_default();
  let results = sqlx::query!(
    r#"SELECT count(*) FILTER (WHERE r.final) AS "finals!", count(DISTINCT r.test_id) FILTER (WHERE r.final) AS "tests!",
              count(*) AS "all!"
       FROM test_results r WHERE r.suite_run_id = $1"#,
    run.parse::<uuid::Uuid>().context("run id")?
  )
  .fetch_one(&pool)
  .await?;
  stack.start_replica(0).await?;
  drop(worker);
  stack.stop_processes().await;
  pool.close().await;
  anyhow::ensure!(
    finished["counts"]["passed"] == json!(TESTS) && results.tests == i64::try_from(TESTS)?,
    "results were lost: {} {results:?}",
    finished["counts"]
  );
  Ok(json!({
    "tests": TESTS,
    "status": finished["status"],
    "counts": finished["counts"],
    "finalResults": results.finals,
    "testsWithAFinalResult": results.tests,
    "resultRows": results.all,
    "units": units.len(),
    "unitsRedelivered": units.iter().filter(|u| u["delivery"].as_i64().unwrap_or(1) > 1).count(),
    "unitsLost": units.iter().filter(|u| u["status"] == "lost").count(),
    "runSeconds": took.as_secs(),
    "runnerKilledAtSecond": runner_killed_at.as_secs(),
    "sessionsHeldBefore": held_before,
    "sessionsMovedAfterMs": crate::stats::ms(moved),
    "sessionRoundTripAfter": crate::stats::summary(&relayed),
    "tunnelBackAfterMs": crate::stats::ms(tunnel_back),
  }))
}
