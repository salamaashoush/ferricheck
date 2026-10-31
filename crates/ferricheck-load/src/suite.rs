//! A large suite across many workers, shipped by the real CLI.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde_json::{Value, json};

use crate::Args;
use crate::api::Org;
use crate::stack::{Stack, write_file};
use crate::stats::{rate, summary};

/// Tests per spec file.
const PER_FILE: usize = 25;

/// A suite of `tests` specs, `PER_FILE` to a file, each taking `millis`;
/// every `fail_every`th fails when that is not zero.
pub fn write_suite(dir: &Path, tests: usize, millis: u64, fail_every: usize) -> anyhow::Result<()> {
  if dir.exists() {
    std::fs::remove_dir_all(dir)?;
  }
  write_file(
    &dir.join("ferridriver.toml"),
    "[test]\ntestMatch = [\"tests/*.test.ts\"]\nworkers = 1\nretries = 0\n",
  )?;
  for file in 0..tests.div_ceil(PER_FILE) {
    let mut spec = String::from("import { test, expect } from '@ferridriver/test';\n\n");
    for case in (file * PER_FILE)..((file + 1) * PER_FILE).min(tests) {
      let expected = i32::from(fail_every > 0 && case % fail_every == fail_every - 1);
      writeln!(
        spec,
        "test('case {case}', async () => {{\n  await new Promise((done) => setTimeout(done, {millis}));\n  expect({case} % 1).toBe({expected});\n}});\n"
      )?;
    }
    write_file(&dir.join(format!("tests/area-{file:04}.test.ts")), &spec)?;
  }
  Ok(())
}

/// Starts a run with `ferricheck run --no-wait` and returns its id and the
/// command's wall time: listing, hashing, uploading and creating the run.
pub async fn ship(
  stack: &Stack,
  org: &Org,
  suite: &Path,
  location: &str,
  extra: &[&str],
) -> anyhow::Result<(String, Duration)> {
  let started = Instant::now();
  let output = tokio::process::Command::new(&stack.bin)
    .args([
      "--output",
      "json",
      "run",
      "--specs",
      "--no-wait",
      "--source",
      "load/suite",
    ])
    .args(["--project", &org.project, "--location", location])
    .arg("-C")
    .arg(suite)
    .arg("--ferridriver")
    .arg(&stack.ferridriver)
    .args(extra)
    .env("FERRICHECK_URL", org.base.as_str())
    .env("FERRICHECK_API_KEY", &org.key)
    .env("FERRICHECK_ORG", &org.slug)
    .env_remove("FERRICHECK_BUILD_ID")
    .env_remove("GITHUB_ACTIONS")
    .output()
    .await
    .context("running ferricheck run")?;
  let took = started.elapsed();
  let answer: Value = serde_json::from_slice(&output.stdout).with_context(|| {
    format!(
      "ferricheck run printed no JSON: {}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    )
  })?;
  let id = answer["data"]["id"]
    .as_str()
    .with_context(|| format!("ferricheck run: {answer} {}", String::from_utf8_lossy(&output.stderr)))?
    .to_owned();
  Ok((id, took))
}

/// Follows a run's results until it ends: (final status, results seen, the
/// time each arrived since `since`).
pub async fn follow(org: &Org, run: &str, since: Instant, limit: Duration) -> anyhow::Result<(Value, Vec<Duration>)> {
  let mut seq = 0i64;
  let mut arrivals = Vec::new();
  let deadline = since + limit;
  loop {
    let page = org
      .get(&org.in_project(&format!("suite-runs/{run}/results?after={seq}&waitSeconds=10")))
      .await?
      .ok("following results")?;
    let items = page["items"].as_array().map_or(0, Vec::len);
    let now = since.elapsed();
    arrivals.extend(std::iter::repeat_n(now, items));
    seq = page["seq"].as_i64().unwrap_or(seq);
    if page["status"] != "running" && items == 0 {
      return Ok((page, arrivals));
    }
    anyhow::ensure!(Instant::now() < deadline, "the run was still going after {limit:?}");
  }
}

/// Times each of the run page's reads `times` times.
async fn page_queries(org: &Org, run: &str, times: usize) -> anyhow::Result<Value> {
  let mut timings = serde_json::Map::new();
  for (name, path) in [
    ("run", format!("suite-runs/{run}")),
    ("tests", format!("suite-runs/{run}/tests")),
    ("firstResultsPage", format!("suite-runs/{run}/results?after=0")),
    ("runList", "suite-runs".to_owned()),
  ] {
    let mut samples = Vec::with_capacity(times);
    for _ in 0..times {
      let started = Instant::now();
      org.get(&org.in_project(&path)).await?.ok(name)?;
      samples.push(started.elapsed());
    }
    timings.insert(name.to_owned(), summary(&samples));
  }
  let started = Instant::now();
  let mut seq = 0i64;
  let mut pages = 0;
  loop {
    let page = org
      .get(&org.in_project(&format!("suite-runs/{run}/results?after={seq}")))
      .await?
      .ok("paging")?;
    pages += 1;
    if page["items"].as_array().is_none_or(Vec::is_empty) {
      break;
    }
    seq = page["seq"].as_i64().context("seq")?;
  }
  timings.insert(
    "allResults".to_owned(),
    json!({ "pages": pages, "ms": crate::stats::ms(started.elapsed()) }),
  );
  Ok(Value::Object(timings))
}

pub async fn run(args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  let org = Org::create(&stack.url(), "Suite", stack.database_url(), "enterprise").await?;
  let (location, slug, tokens) = org.location("suite pool", args.suite_runners).await?;
  for (n, token) in tokens.iter().enumerate() {
    stack.runner(
      &format!("suite-{n}"),
      token,
      args.suite_browsers * 2,
      args.suite_browsers,
    )?;
  }
  org.wait_runners(&location, args.suite_runners).await?;

  let suite = stack.path("suites/large");
  write_suite(&suite, args.tests, 20, 0)?;
  let listed = Instant::now();
  let listing = tokio::process::Command::new(&stack.ferridriver)
    .args(["test", "--list", "--format", "json", "--no-inherit"])
    .current_dir(&suite)
    .output()
    .await?;
  anyhow::ensure!(
    listing.status.success(),
    "listing failed: {}",
    String::from_utf8_lossy(&listing.stderr)
  );
  let listing_took = listed.elapsed();

  let replica = org.at(&stack.replicas[0].url());
  let (id, shipped) = ship(stack, &replica, &suite, &slug, &[]).await?;
  let since = Instant::now();
  let (last, arrivals) = follow(&org, &id, since, Duration::from_mins(30)).await?;
  let detail = org.get(&org.in_project(&format!("suite-runs/{id}"))).await?.ok("run")?;
  let units = detail["units"].as_array().cloned().unwrap_or_default();
  let first = arrivals.first().copied().unwrap_or_default();
  let ended = arrivals.last().copied().unwrap_or_default();
  let mut peak = 0;
  for window in 0..=ended.as_secs() {
    let start = Duration::from_secs(window);
    let end = start + Duration::from_secs(5);
    peak = peak.max(arrivals.iter().filter(|t| **t >= start && **t < end).count());
  }
  let queries = page_queries(&org, &id, 20).await?;
  let memory = stack.memory().await;
  stack.stop_processes().await;
  anyhow::ensure!(
    last["counts"]["total"] == json!(args.tests) && last["counts"]["passed"] == json!(args.tests),
    "not every test passed: {}",
    last["counts"]
  );
  Ok(json!({
    "tests": args.tests,
    "workers": { "runners": args.suite_runners, "browserSlotsEach": args.suite_browsers },
    "status": last["status"],
    "counts": last["counts"],
    "units": units.len(),
    "unitDeliveriesOverOne": units.iter().filter(|u| u["delivery"].as_i64().unwrap_or(1) > 1).count(),
    "listingMs": crate::stats::ms(listing_took),
    "shipMs": crate::stats::ms(shipped),
    "firstResultAfterMs": crate::stats::ms(first),
    "allResultsAfterMs": crate::stats::ms(ended),
    "ingestPerSecond": rate(arrivals.len(), ended.saturating_sub(first)),
    "peakIngestPerSecond": rate(peak, Duration::from_secs(5)),
    "runPage": queries,
    "memory": memory,
  }))
}
