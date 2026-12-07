//! Scheduled runs at a fixed rate through one public location shared by
//! many organizations, the path every monitor takes: a schedule falls due,
//! a runner claims the job, acknowledges it and reports the run. Runners
//! here are stand-ins speaking the runner protocol through the balancer,
//! each holding a job for `--exec-ms` as if running an HTTP check, so the
//! control plane and its database are what is measured. Checks are made
//! through the API, one per organization, and copied in the database to
//! reach the rate.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use ferricheck_core::protocol::{
  Capabilities, ClaimRequest, ClaimResponse, HeartbeatRequest, PROTOCOL_VERSION, RegisterRequest, RegisterResponse,
  ResourceSlots, Slot,
};
use ferricheck_core::{Isolation, JobKind};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::Args;
use crate::api::Org;
use crate::stack::{PUBLIC_LOCATION, PUBLIC_LOCATION_KEY, Stack};
use crate::stats::{ms, summary};

/// Every check's interval: the rate is as many checks a minute.
const INTERVAL_SECONDS: u32 = 60;
/// Runs falling due this soon after the start are left out of the lag, while
/// the runners come up.
const WARM_UP: Duration = Duration::from_secs(30);
const SAMPLE_EVERY: Duration = Duration::from_secs(5);

struct Tenant {
  slug: String,
  checks: u32,
}

/// What the stand-in runners did, across all of them.
#[derive(Default)]
struct Counters {
  register_failures: AtomicU64,
  claims: AtomicU64,
  offers: AtomicU64,
  acks: AtomicU64,
  ack_failures: AtomicU64,
  reports: AtomicU64,
  report_failures: AtomicU64,
  /// How long each claim that was offered work took to answer.
  offered_in: Mutex<Vec<Duration>>,
}

fn count(value: &AtomicU64) -> u64 {
  value.load(Ordering::Relaxed)
}

fn float(value: u64) -> f64 {
  f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

pub async fn run(args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  anyhow::ensure!(args.tenants >= 1, "--tenants takes one at least");
  let pool = PgPool::connect(stack.database_url()).await?;
  let location = sqlx::query_scalar!(
    "SELECT id FROM locations WHERE org_id IS NULL AND slug = $1 AND deleted_at IS NULL",
    PUBLIC_LOCATION,
  )
  .fetch_one(&pool)
  .await
  .context("the stack's public location")?;
  let seeding = Instant::now();
  let (tenants, origin) = seed(args, stack, &pool, location).await?;
  println!(
    "  {} checks in {} organizations made in {:.0} s",
    args.per_minute,
    tenants.len(),
    seeding.elapsed().as_secs_f64()
  );
  let statements = Statements::start(&pool).await;

  let counters = Arc::new(Counters::default());
  let claiming = Arc::new(AtomicBool::new(true));
  let stop = Arc::new(AtomicBool::new(false));
  // One after another, so the runs measure dispatch rather than many
  // runners registering with one key at the same moment.
  let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
  let mut sessions = Vec::new();
  for n in 0..args.dispatch_runners {
    sessions.push(register(&http, &stack.url(), n, args.dispatch_slots, &counters).await?);
  }
  let mut runners = Vec::new();
  for session in sessions {
    let (counters, claiming, stop) = (counters.clone(), claiming.clone(), stop.clone());
    let (base, slots, exec) = (stack.url(), args.dispatch_slots, Duration::from_millis(args.exec_ms));
    runners.push(tokio::spawn(async move {
      runner(session, base, slots, exec, &counters, &claiming, &stop).await
    }));
  }

  let started = Instant::now();
  let total = Duration::from_secs(args.dispatch_seconds + args.outage_seconds)
    + if args.outage_seconds > 0 {
      Duration::from_mins(1)
    } else {
      Duration::ZERO
    };
  let mut samples = Vec::new();
  let mut cpu = Cpu::read(&pool).await;
  let mut last_reports = 0;
  while started.elapsed() < total {
    tokio::time::sleep(SAMPLE_EVERY).await;
    let at = started.elapsed();
    let outage = args.outage_seconds > 0
      && at >= Duration::from_secs(args.dispatch_seconds)
      && at < Duration::from_secs(args.dispatch_seconds + args.outage_seconds);
    claiming.store(!outage, Ordering::Relaxed);
    let now = Cpu::read(&pool).await;
    let cores = cpu.zip(now).map(|(before, after)| after.cores_since(&before));
    cpu = now;
    let reports = count(&counters.reports);
    let sample = sample(
      &pool,
      at,
      outage,
      cores,
      float(reports - last_reports) / SAMPLE_EVERY.as_secs_f64(),
    )
    .await?;
    last_reports = reports;
    println!("  {sample}");
    samples.push(sample);
  }
  stop.store(true, Ordering::Relaxed);
  for runner in runners {
    runner.await??;
  }

  let report = json!({
    "perMinute": args.per_minute,
    "tenants": args.tenants,
    "bigShare": args.big_share,
    "runners": args.dispatch_runners,
    "slotsEach": args.dispatch_slots,
    "execMs": args.exec_ms,
    "seconds": args.dispatch_seconds,
    "outageSeconds": args.outage_seconds,
    "database": database(&pool).await?,
    "runner": runner_report(&counters),
    "lag": lag(&pool, &tenants, origin, args).await?,
    "databaseCores": cores_summary(&samples),
    "claimStatement": statements.matching(&pool, "%claim_candidates%").await,
    "statements": statements.top(&pool).await,
    "replicas": replica_timings(stack).await,
    "samples": samples,
  });
  pool.close().await;
  Ok(report)
}

/// The tenants, each with one check made through the API and the rest
/// copied from it, their schedules spread over one interval from a few
/// seconds on.
async fn seed(
  args: &Args,
  stack: &Stack,
  pool: &PgPool,
  location: Uuid,
) -> anyhow::Result<(Vec<Tenant>, chrono::DateTime<chrono::Utc>)> {
  anyhow::ensure!(args.big_share <= 100, "--big-share is a percentage");
  let total = args.per_minute;
  let small = if args.tenants > 1 {
    u32::try_from(u64::from(total) * u64::from(100 - args.big_share) / 100 / u64::from(args.tenants - 1))?
  } else {
    0
  };
  let big = total.saturating_sub(small * (args.tenants - 1));
  let mut tenants = Vec::new();
  let mut orgs = Vec::new();
  for n in 0..args.tenants {
    let org = Org::create(
      &stack.url(),
      &format!("Dispatch {n}"),
      stack.database_url(),
      "enterprise",
    )
    .await?;
    let made = org
      .post(
        &org.in_project("checks"),
        json!({ "name": "health", "kind": "http", "config": { "url": "https://example.com/health" },
                "intervalSeconds": INTERVAL_SECONDS, "locations": [location] }),
      )
      .await?
      .ok("creating a check")?;
    let check: Uuid = made["id"].as_str().context("check id")?.parse()?;
    let checks = if n == 0 { big } else { small };
    copy_check(pool, check, checks.saturating_sub(1)).await?;
    orgs.push(
      sqlx::query_scalar!("SELECT org_id FROM checks WHERE id = $1", check)
        .fetch_one(pool)
        .await?,
    );
    tenants.push(Tenant {
      slug: org.slug.clone(),
      checks,
    });
  }
  sqlx::query!("ANALYZE").execute(pool).await?;
  let mut tx = pool.begin().await?;
  let origin = sqlx::query_scalar!(r#"SELECT now() AS "origin!""#)
    .fetch_one(&mut *tx)
    .await?;
  sqlx::query!(
    "UPDATE schedules s SET next_run_at = now() + interval '20 seconds' + random() * make_interval(secs => $2)
     FROM checks c WHERE c.id = s.check_id AND c.org_id = ANY($1)",
    &orgs,
    f64::from(INTERVAL_SECONDS),
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok((tenants, origin))
}

/// `copies` more checks like `check`, at its locations and on its schedule.
async fn copy_check(pool: &PgPool, check: Uuid, copies: u32) -> anyhow::Result<()> {
  if copies == 0 {
    return Ok(());
  }
  sqlx::query!(
    "WITH made AS (
       INSERT INTO checks (org_id, project_id, name, kind, config, enabled, interval_seconds, timeout_ms, retries,
                           degraded_ms, failure_threshold, recovery_threshold, tags, retry_delay_seconds,
                           retry_backoff, location_quorum, run_strategy, severity, retry_elsewhere, environment_id,
                           variables, tunnel_id, runner_labels, reads)
       SELECT c.org_id, c.project_id, c.name || ' ' || n, c.kind, c.config, c.enabled, c.interval_seconds,
              c.timeout_ms, c.retries, c.degraded_ms, c.failure_threshold, c.recovery_threshold, c.tags,
              c.retry_delay_seconds, c.retry_backoff, c.location_quorum, c.run_strategy, c.severity,
              c.retry_elsewhere, c.environment_id, c.variables, c.tunnel_id, c.runner_labels, c.reads
       FROM checks c, generate_series(1, $2) n WHERE c.id = $1
       RETURNING id
     ),
     placed AS (
       INSERT INTO check_locations (check_id, location_id)
       SELECT m.id, cl.location_id FROM made m, check_locations cl WHERE cl.check_id = $1
       RETURNING check_id, location_id
     )
     INSERT INTO schedules (check_id, location_id, next_run_at)
     SELECT check_id, location_id, now() + interval '1 day' FROM placed",
    check,
    i32::try_from(copies)?,
  )
  .execute(pool)
  .await?;
  Ok(())
}

fn capabilities(slots: u32, free: u32) -> Capabilities {
  Capabilities {
    kinds: vec![JobKind::Run, JobKind::Trial],
    browsers: Vec::new(),
    browsers_probed: true,
    ferridriver: None,
    wlandr: None,
    os: "linux".to_owned(),
    arch: "aarch64".to_owned(),
    slots: ResourceSlots {
      cpu: Slot { total: slots, free },
      browser: Slot::default(),
    },
    labels: Vec::new(),
    isolation: Isolation::Sandbox,
    worker_pool: false,
    standby_sandboxes: 0,
    mobile_devices: Vec::new(),
  }
}

/// A runner of the public location: it claims while it has a free slot,
/// acknowledges each job it is offered, holds it for `exec` and reports it
/// passed, and heartbeats the jobs it holds, as a runner does.
async fn runner(
  session: String,
  base: url::Url,
  slots: u32,
  exec: Duration,
  counters: &Arc<Counters>,
  claiming: &AtomicBool,
  stop: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
  let http = reqwest::Client::builder()
    .pool_max_idle_per_host(usize::try_from(slots)? + 4)
    .timeout(Duration::from_secs(60))
    .build()?;
  let free = Arc::new(AtomicU32::new(slots));
  let running = Arc::new(Mutex::new(Vec::<Uuid>::new()));
  let heartbeats = {
    let (http, base, session, free, running, stop) = (
      http.clone(),
      base.clone(),
      session.clone(),
      free.clone(),
      running.clone(),
      stop.clone(),
    );
    tokio::spawn(async move {
      while !stop.load(Ordering::Relaxed) {
        let request = HeartbeatRequest {
          version: env!("CARGO_PKG_VERSION").to_owned(),
          protocol: PROTOCOL_VERSION,
          running: running.lock().map_or_default(|held| held.clone()),
          capabilities: capabilities(slots, free.load(Ordering::Relaxed)),
          wait_ms: 10_000,
        };
        let Ok(url) = base.join("runner/v1/heartbeat") else {
          return;
        };
        if http
          .post(url)
          .bearer_auth(&session)
          .json(&request)
          .send()
          .await
          .is_err()
        {
          tokio::time::sleep(Duration::from_secs(1)).await;
        }
      }
    })
  };
  let mut jobs = tokio::task::JoinSet::new();
  while !stop.load(Ordering::Relaxed) {
    while jobs.try_join_next().is_some() {}
    let room = free.load(Ordering::Relaxed);
    if !claiming.load(Ordering::Relaxed) || room == 0 {
      tokio::time::sleep(Duration::from_millis(50)).await;
      continue;
    }
    let asked = Instant::now();
    let answer = http
      .post(base.join("runner/v1/claim")?)
      .bearer_auth(&session)
      .json(&ClaimRequest {
        capacity: room,
        wait_ms: 2_000,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        capabilities: capabilities(slots, room),
      })
      .send()
      .await;
    counters.claims.fetch_add(1, Ordering::Relaxed);
    let claimed: ClaimResponse = match answer {
      Ok(response) if response.status().is_success() => response.json().await?,
      Ok(_) | Err(_) => {
        tokio::time::sleep(Duration::from_millis(500)).await;
        continue;
      },
    };
    if !claimed.offers.is_empty()
      && let Ok(mut taken) = counters.offered_in.lock()
    {
      taken.push(asked.elapsed());
    }
    for offer in claimed.offers {
      counters.offers.fetch_add(1, Ordering::Relaxed);
      free.fetch_sub(1, Ordering::Relaxed);
      let (http, base, counters, free, running) = (
        http.clone(),
        base.clone(),
        counters.clone(),
        free.clone(),
        running.clone(),
      );
      jobs.spawn(async move {
        run_job(&http, &base, offer.id, &offer.token, exec, &counters, &running).await;
        free.fetch_add(1, Ordering::Relaxed);
      });
    }
  }
  while jobs.join_next().await.is_some() {}
  heartbeats.abort();
  Ok(())
}

/// Registers with the public location's key, asking again after a failure
/// as a runner does; returns the session token.
async fn register(
  http: &reqwest::Client,
  base: &url::Url,
  n: u32,
  slots: u32,
  counters: &Counters,
) -> anyhow::Result<String> {
  let request = RegisterRequest {
    instance: Uuid::now_v7(),
    name: Some(format!("dispatch-{n}")),
    hostname: format!("dispatch-{n}"),
    version: env!("CARGO_PKG_VERSION").to_owned(),
    protocol: PROTOCOL_VERSION,
    capabilities: capabilities(slots, slots),
  };
  let mut attempts = 0;
  loop {
    let answer = http
      .post(base.join("runner/v1/register")?)
      .bearer_auth(PUBLIC_LOCATION_KEY)
      .json(&request)
      .send()
      .await;
    match answer {
      Ok(response) if response.status().is_success() => {
        return Ok(response.json::<RegisterResponse>().await?.session_token);
      },
      _ if attempts < 10 => {
        attempts += 1;
        counters.register_failures.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(1)).await;
      },
      Ok(response) => anyhow::bail!("registering failed: {}", response.status()),
      Err(error) => return Err(error.into()),
    }
  }
}

async fn run_job(
  http: &reqwest::Client,
  base: &url::Url,
  job: Uuid,
  token: &str,
  exec: Duration,
  counters: &Counters,
  running: &Mutex<Vec<Uuid>>,
) {
  let acked = match base.join(&format!("runner/v1/jobs/{job}/ack")) {
    Ok(url) => http.post(url).bearer_auth(token).json(&json!({})).send().await,
    Err(_) => return,
  };
  counters.acks.fetch_add(1, Ordering::Relaxed);
  if !acked.is_ok_and(|response| response.status().is_success()) {
    counters.ack_failures.fetch_add(1, Ordering::Relaxed);
    return;
  }
  if let Ok(mut held) = running.lock() {
    held.push(job);
  }
  let started_at = chrono::Utc::now();
  tokio::time::sleep(exec).await;
  let reported = match base.join(&format!("runner/v1/jobs/{job}/report")) {
    Ok(url) => {
      http
        .post(url)
        .bearer_auth(token)
        .json(&json!({ "status": "passed", "startedAt": started_at, "durationMs": 182, "detail": detail() }))
        .send()
        .await
    },
    Err(_) => return,
  };
  if reported.is_ok_and(|response| response.status().is_success()) {
    counters.reports.fetch_add(1, Ordering::Relaxed);
  } else {
    counters.report_failures.fetch_add(1, Ordering::Relaxed);
  }
  if let Ok(mut held) = running.lock() {
    held.retain(|id| *id != job);
  }
}

/// An HTTP check's detail as a runner reports it: headers, timings and the
/// start of the body.
fn detail() -> Value {
  json!({
    "assertions": [{ "source": "status_code", "comparison": "equals", "target": "200", "actual": "200", "passed": true }],
    "timings": { "dnsMs": 4, "connectMs": 21, "tlsMs": 38, "firstByteMs": 112, "downloadMs": 2, "totalMs": 182 },
    "response": {
      "status": 200,
      "headers": [["content-type", "application/json; charset=utf-8"], ["content-length", "86"],
                  ["cache-control", "no-store"], ["date", "Sun, 15 Nov 2026 10:00:00 GMT"], ["server", "nginx"],
                  ["strict-transport-security", "max-age=63072000; includeSubDomains"],
                  ["x-request-id", "7f3c2a9e-4b1d-4c8a-9e2f-1a6b3c5d7e9f"], ["vary", "Accept-Encoding"]],
      "bodyPreview": "{\"status\":\"ok\",\"version\":\"4.12.1\",\"database\":\"ok\",\"queue\":\"ok\"}",
      "bodyBytes": 86,
    },
  })
}

fn runner_report(counters: &Counters) -> Value {
  let offered_in = counters.offered_in.lock().map_or(Value::Null, |taken| summary(&taken));
  json!({
    "registerFailures": count(&counters.register_failures),
    "claims": count(&counters.claims),
    "claimsOfferedWork": offered_in,
    "offers": count(&counters.offers),
    "acks": count(&counters.acks),
    "ackFailures": count(&counters.ack_failures),
    "reports": count(&counters.reports),
    "reportFailures": count(&counters.report_failures),
  })
}

/// The queue and the schedules every few seconds.
async fn sample(pool: &PgPool, at: Duration, outage: bool, cores: Option<f64>, reports: f64) -> anyhow::Result<Value> {
  let row = sqlx::query!(
    r#"SELECT (SELECT count(*) FROM jobs WHERE status = 'queued') AS "queued!",
              (SELECT count(*) FROM jobs WHERE status = 'queued' AND deadline <= now()) AS "late!",
              (SELECT count(*) FROM jobs WHERE status IN ('offered', 'leased')) AS "held!",
              (SELECT count(*) FROM schedules WHERE next_run_at <= now()) AS "due!",
              (SELECT extract(epoch FROM now() - min(next_run_at))::float8 FROM schedules WHERE next_run_at <= now())
                AS "scheduler_behind?",
              (SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()) AS "connections!""#
  )
  .fetch_one(pool)
  .await?;
  Ok(json!({
    "t": at.as_secs(),
    "outage": outage,
    "queued": row.queued,
    "queuedPastDeadline": row.late,
    "held": row.held,
    "schedulesDue": row.due,
    "schedulerBehindS": row.scheduler_behind,
    "connections": row.connections,
    "reportsPerS": reports,
    "databaseCores": cores,
  }))
}

/// Start lag per organization: from when each run fell due until a runner
/// acknowledged it, for the runs due in the steady phase after warming up,
/// each of which had its whole interval to start before the phase ended.
async fn lag(
  pool: &PgPool,
  tenants: &[Tenant],
  origin: chrono::DateTime<chrono::Utc>,
  args: &Args,
) -> anyhow::Result<Value> {
  let window = Duration::from_secs(args.dispatch_seconds).saturating_sub(Duration::from_secs(INTERVAL_SECONDS.into()));
  anyhow::ensure!(
    window > WARM_UP,
    "--dispatch-seconds must leave a minute after warming up"
  );
  let mut by_tenant = Vec::new();
  for tenant in tenants {
    let rows = sqlx::query!(
      r#"SELECT extract(epoch FROM j.leased_at - (j.deadline - make_interval(secs => c.interval_seconds)))::float8
                  AS "lag?",
                j.leased_at IS NULL AS "not_started!"
         FROM jobs j JOIN checks c ON c.id = j.check_id JOIN organizations o ON o.id = j.org_id
         WHERE o.slug = $1 AND j.trigger = 'schedule' AND j.kind = 'run'
           AND j.deadline - make_interval(secs => c.interval_seconds) >= $2::timestamptz + make_interval(secs => $3)
           AND j.deadline - make_interval(secs => c.interval_seconds) < $2::timestamptz + make_interval(secs => $4)"#,
      tenant.slug,
      origin,
      WARM_UP.as_secs_f64(),
      window.as_secs_f64(),
    )
    .fetch_all(pool)
    .await?;
    let started: Vec<Duration> = rows
      .iter()
      .filter_map(|row| row.lag)
      .map(|seconds| Duration::from_secs_f64(seconds.max(0.0)))
      .collect();
    by_tenant.push(json!({
      "organization": tenant.slug,
      "checks": tenant.checks,
      "due": rows.len(),
      "notStarted": rows.iter().filter(|row| row.not_started).count(),
      "startLag": summary(&started),
    }));
  }
  Ok(Value::Array(by_tenant))
}

fn cores_summary(samples: &[Value]) -> Value {
  let cores: Vec<f64> = samples.iter().filter_map(|s| s["databaseCores"].as_f64()).collect();
  if cores.is_empty() {
    return Value::Null;
  }
  let mean = cores.iter().sum::<f64>() / f64::from(u32::try_from(cores.len()).unwrap_or(u32::MAX));
  let peak = cores.iter().copied().fold(0.0, f64::max);
  json!({ "mean": (mean * 100.0).round() / 100.0, "peak": (peak * 100.0).round() / 100.0 })
}

async fn database(pool: &PgPool) -> anyhow::Result<Value> {
  let version = sqlx::query_scalar!(r#"SELECT version() AS "version!""#)
    .fetch_one(pool)
    .await?;
  Ok(json!({ "version": version }))
}

/// How long the replicas took to answer the runner protocol's routes, and
/// how long a request waited for a database connection, read from their
/// Prometheus histograms over the whole run: requests by route, the mean and
/// the bucket bounds p50, p95 and p99 fall under.
async fn replica_timings(stack: &Stack) -> Value {
  let http = reqwest::Client::new();
  let mut histograms: std::collections::BTreeMap<String, Histogram> = std::collections::BTreeMap::new();
  for replica in &stack.replicas {
    let Ok(response) = http.get(replica.metrics_url()).send().await else {
      continue;
    };
    let Ok(text) = response.text().await else {
      continue;
    };
    for line in text.lines().filter(|line| !line.starts_with('#')) {
      let Some((series, value)) = line.rsplit_once(' ') else {
        continue;
      };
      let Ok(value) = value.parse::<f64>() else {
        continue;
      };
      let Some((name, labels)) = series.split_once('{') else {
        continue;
      };
      let label = |key: &str| {
        labels
          .split(',')
          .find_map(|pair| pair.strip_prefix(&format!("{key}=\"")))
          .map(|rest| rest.trim_end_matches('}').trim_end_matches('"').to_owned())
      };
      let key = match name
        .trim_end_matches("_bucket")
        .trim_end_matches("_sum")
        .trim_end_matches("_count")
      {
        "ferricheck_http_request_duration_seconds" => match label("route") {
          Some(route) if route.starts_with("/runner/") => route,
          _ => continue,
        },
        "ferricheck_database_pool_wait_seconds" => format!("pool wait: {}", label("pool").unwrap_or_default()),
        "ferricheck_claim_wait_seconds" => format!("claim wait: {}", label("outcome").unwrap_or_default()),
        _ => continue,
      };
      let histogram = histograms.entry(key).or_default();
      if name.ends_with("_bucket") {
        if let Some(bound) = label("le").and_then(|le| le.parse::<f64>().ok()) {
          *histogram.buckets.entry(bound.to_bits()).or_default() += value;
        }
      } else if name.ends_with("_sum") {
        histogram.sum += value;
      } else if name.ends_with("_count") {
        histogram.count += value;
      }
    }
  }
  histograms
    .into_iter()
    .map(|(key, histogram)| (key, histogram.summary()))
    .collect::<serde_json::Map<_, _>>()
    .into()
}

#[derive(Default)]
struct Histogram {
  /// Cumulative counts by upper bound, keyed by the bound's bits so they
  /// sort as the bounds do (every bound is positive).
  buckets: std::collections::BTreeMap<u64, f64>,
  sum: f64,
  count: f64,
}

impl Histogram {
  fn summary(&self) -> Value {
    let under = |quantile: f64| {
      self
        .buckets
        .iter()
        .find(|(_, cumulative)| **cumulative >= quantile * self.count)
        .map(|(bound, _)| f64::from_bits(*bound) * 1000.0)
    };
    json!({
      "requests": self.count,
      "meanMs": if self.count > 0.0 { (self.sum / self.count * 100_000.0).round() / 100.0 } else { 0.0 },
      "p50UnderMs": under(0.5),
      "p95UnderMs": under(0.95),
      "p99UnderMs": under(0.99),
    })
  }
}

/// CPU the database's processes have used, from their control group, when
/// the database lets this role read it (a superuser, as a load database's
/// owner is).
#[derive(Debug, Clone, Copy)]
struct Cpu {
  used_us: u64,
  at: Instant,
}

impl Cpu {
  async fn read(pool: &PgPool) -> Option<Self> {
    let stat = sqlx::query_scalar!(r#"SELECT pg_read_file('/sys/fs/cgroup/cpu.stat') AS "stat!""#)
      .fetch_one(pool)
      .await
      .ok()?;
    let used_us = stat
      .lines()
      .find_map(|line| line.strip_prefix("usage_usec "))?
      .trim()
      .parse()
      .ok()?;
    Some(Self {
      used_us,
      at: Instant::now(),
    })
  }

  fn cores_since(&self, before: &Self) -> f64 {
    let used = Duration::from_micros(self.used_us.saturating_sub(before.used_us));
    let cores = used.as_secs_f64() / self.at.duration_since(before.at).as_secs_f64().max(0.001);
    (cores * 100.0).round() / 100.0
  }
}

/// The database's statements from the start of the run, by total time,
/// where `pg_stat_statements` is loaded.
struct Statements {
  available: bool,
}

impl Statements {
  async fn start(pool: &PgPool) -> Self {
    // Not checked against the schema: the extension is the database
    // operator's to load, and these name nothing a request supplies.
    let available = sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements")
      .execute(pool)
      .await
      .is_ok()
      && sqlx::query("SELECT pg_stat_statements_reset()")
        .execute(pool)
        .await
        .is_ok();
    Self { available }
  }

  /// Calls and time of the statements whose text is like `pattern`, the
  /// claim's among them, taken together.
  async fn matching(&self, pool: &PgPool, pattern: &str) -> Value {
    if !self.available {
      return Value::Null;
    }
    let row: Option<(i64, f64, f64, f64)> = sqlx::query_as(
      "SELECT sum(s.calls)::bigint, sum(s.total_exec_time) / greatest(sum(s.calls), 1), max(s.max_exec_time),
              max(s.stddev_exec_time)
       FROM pg_stat_statements s JOIN pg_database d ON d.oid = s.dbid
       WHERE d.datname = current_database() AND s.query LIKE $1
       HAVING sum(s.calls) > 0",
    )
    .bind(pattern)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    row.map_or(Value::Null, |(calls, mean, max, stddev)| {
      let round = |value: f64| (value * 100.0).round() / 100.0;
      json!({ "calls": calls, "meanMs": round(mean), "maxMs": round(max), "stddevMs": round(stddev) })
    })
  }

  async fn top(&self, pool: &PgPool) -> Value {
    if !self.available {
      return Value::Null;
    }
    let rows: Vec<(String, i64, f64, f64)> = sqlx::query_as(
      "SELECT left(regexp_replace(s.query, '\\s+', ' ', 'g'), 160), s.calls, s.mean_exec_time, s.total_exec_time
       FROM pg_stat_statements s JOIN pg_database d ON d.oid = s.dbid
       WHERE d.datname = current_database()
       ORDER BY s.total_exec_time DESC LIMIT 30",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    Value::Array(
      rows
        .into_iter()
        .map(|(query, calls, mean, total)| {
          json!({ "query": query, "calls": calls, "meanMs": (mean * 100.0).round() / 100.0,
                  "totalMs": ms(Duration::from_secs_f64(total / 1000.0)) })
        })
        .collect(),
    )
  }
}
