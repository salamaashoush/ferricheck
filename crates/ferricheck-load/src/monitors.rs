//! Monitors keeping their schedule while a CI burst fills the same pool.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::Args;
use crate::api::Org;
use crate::stack::Stack;
use crate::stats::summary;

/// Answers every request with a 200.
pub async fn target() -> anyhow::Result<SocketAddr> {
  let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
  let address = listener.local_addr()?;
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        while let Ok(n) = stream.read(&mut buffer).await {
          if n == 0 {
            break;
          }
          let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: text/plain\r\n\r\nok";
          if stream.write_all(ok).await.is_err() {
            break;
          }
        }
      });
    }
  });
  Ok(address)
}

/// How late the scheduled runs that started in `[from, to)` were against
/// when they fell due, and how many were not run at all.
/// The window and `now` are offsets from the scenario's start.
async fn lag(pool: &sqlx::PgPool, org: &str, from: Duration, to: Duration, now: Duration) -> anyhow::Result<Value> {
  let from = now.saturating_sub(from).as_secs_f64();
  let to = now.saturating_sub(to).as_secs_f64();
  let rows = sqlx::query!(
    r#"SELECT extract(epoch FROM (r.started_at - j.scheduled_at))::float8 AS "late!",
              r.error_cause, r.status
       FROM runs r JOIN jobs j ON j.id = r.job_id JOIN organizations o ON o.id = r.org_id
       WHERE o.slug = $1 AND r.trigger = 'schedule'
         AND r.started_at >= now() - make_interval(secs => $2)
         AND r.started_at < now() - make_interval(secs => $3)"#,
    org,
    from,
    to,
  )
  .fetch_all(pool)
  .await?;
  let late: Vec<Duration> = rows
    .iter()
    .filter(|row| row.error_cause.is_none())
    .map(|row| Duration::from_secs_f64(row.late.max(0.0)))
    .collect();
  Ok(json!({
    "runs": rows.len(),
    "lateness": summary(&late),
    "notRun": rows.iter().filter(|row| matches!(row.error_cause.as_deref(), Some("platform" | "tunnel_offline"))).count(),
    "failed": rows.iter().filter(|row| row.status == "failed").count(),
  }))
}

pub async fn run(args: &Args, stack: &mut Stack) -> anyhow::Result<Value> {
  let org = Org::create(&stack.url(), "Monitors", stack.database_url(), "enterprise").await?;
  let (location, slug, tokens) = org.location("monitor pool", 2).await?;
  for (n, token) in tokens.iter().enumerate() {
    stack.runner(&format!("monitors-{n}"), token, 16, 4)?;
  }
  org.wait_runners(&location, 2).await?;
  let address = target().await?;
  let since = Instant::now();
  futures::stream::iter(0..args.monitors)
    .map(|n| {
      let (org, location) = (&org, &location);
      async move {
        org
          .post(
            &org.in_project("checks"),
            json!({ "name": format!("monitor {n}"), "kind": "http",
                    "config": { "url": format!("http://{address}/{n}") },
                    "intervalSeconds": args.monitor_interval, "locations": [location] }),
          )
          .await?
          .ok("creating a monitor")
          .map(drop)
      }
    })
    .buffer_unordered(10)
    .collect::<Vec<_>>()
    .await
    .into_iter()
    .collect::<anyhow::Result<Vec<()>>>()?;
  let created = since.elapsed();
  println!("  {} monitors created; settling for two minutes", args.monitors);
  tokio::time::sleep(Duration::from_mins(2)).await;
  let burst_from = since.elapsed();

  let suite = stack.path("suites/burst");
  crate::suite::write_suite(&suite, args.burst_tests, 200, 0)?;
  let (run, _) = crate::suite::ship(stack, &org, &suite, &slug, &[]).await?;
  let (finished, _) = crate::suite::follow(&org, &run, Instant::now(), Duration::from_mins(30)).await?;
  let burst_to = since.elapsed();
  println!("  burst done; one more minute of monitors alone");
  tokio::time::sleep(Duration::from_mins(1)).await;
  let after_to = since.elapsed();

  let pool = sqlx::PgPool::connect(stack.database_url()).await?;
  let now = since.elapsed();
  let report = json!({
    "monitors": args.monitors,
    "intervalSeconds": args.monitor_interval,
    "runners": 2,
    "slotsEach": { "cpu": 16, "browser": 4 },
    "createMs": crate::stats::ms(created),
    "burst": { "tests": args.burst_tests, "status": finished["status"], "counts": finished["counts"],
               "seconds": burst_to.saturating_sub(burst_from).as_secs() },
    "before": lag(&pool, &org.slug, created + Duration::from_secs(30), burst_from, now).await?,
    "duringBurst": lag(&pool, &org.slug, burst_from, burst_to, now).await?,
    "after": lag(&pool, &org.slug, burst_to, after_to, now).await?,
  });
  pool.close().await;
  stack.stop_processes().await;
  Ok(report)
}
