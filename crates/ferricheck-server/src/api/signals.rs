//! What an autoscaler reads about a pool: work queued, offered and running
//! by requirement, how long the oldest has waited, the slots its connected
//! workers have free, the work none of them can run, and the warm floor its
//! schedule asks for. The same numbers come as an API for one pool and as
//! Prometheus series for every pool, read from the database each time, so
//! every replica answers alike.

use std::fmt::Write as _;

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Utc};
use ferricheck_core::{BrowserName, Isolation, JobKind, Resource};
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::{Actor, OrgAccess};
use crate::engine::record::CONTROL_PLANE_LOCATION;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Requirement series exported per pool; the rest are summed into one
/// series whose kind is `other`, so labels a suite run invents cannot grow
/// the scrape without bound.
const MAX_SERIES_PER_POOL: usize = 16;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(signal))
}

#[derive(Debug, Clone, Copy, Default, Serialize, utoipa::ToSchema)]
pub struct SlotCount {
  pub free: i64,
  pub total: i64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, utoipa::ToSchema)]
pub struct Slots {
  pub cpu: SlotCount,
  pub browser: SlotCount,
}

/// Work needing one set of requirements at the pool.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequirementSignal {
  pub kind: JobKind,
  pub resource: Resource,
  pub browser: Option<BrowserName>,
  /// Every browser the work launches, when it launches more than one.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub browsers: Vec<BrowserName>,
  pub labels: Vec<String>,
  pub isolation: Isolation,
  /// Due and waiting for a worker.
  pub queued: i64,
  /// Handed to a worker that has not started it yet.
  pub offered: i64,
  pub running: i64,
  pub oldest_queued_seconds: Option<i64>,
  /// Connected workers able to run it, and the slots of its resource they
  /// have free.
  pub workers: i64,
  pub free_slots: i64,
  /// Queued work no connected worker can run.
  pub unsatisfiable: i64,
  /// Whether a worker of this pool has ever said it can run it (or none
  /// has said anything yet): more workers like them would help.
  pub scalable: bool,
}

impl RequirementSignal {
  /// The browser the work needs, or each of several joined with commas.
  fn browser_label(&self) -> String {
    if self.browsers.is_empty() {
      self.browser.map(|b| b.as_str().to_owned()).unwrap_or_default()
    } else {
      self.browsers.iter().map(|b| b.as_str()).collect::<Vec<_>>().join(",")
    }
  }
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolSignal {
  pub pool_id: Uuid,
  pub slug: String,
  pub name: String,
  pub public: bool,
  pub at: DateTime<Utc>,
  /// Workers that called in within two minutes.
  pub workers: i64,
  /// Free and total slots across them, per resource.
  pub slots: Slots,
  pub queued: i64,
  pub offered: i64,
  pub running: i64,
  pub unsatisfiable: i64,
  pub oldest_queued_seconds: Option<i64>,
  /// The warm floor the pool's minimum schedule asks for now.
  pub desired_minimum: i32,
  /// Workers to run what is running, offered and queued (work more
  /// workers could take), at the pool's usual slots per worker, and never
  /// below `desiredMinimum`. An autoscaler targets this with a target of 1.
  pub desired_workers: i64,
  pub requirements: Vec<RequirementSignal>,
}

struct PoolRow {
  id: Uuid,
  slug: String,
  name: String,
  public: bool,
  desired_minimum: i32,
  workers: i64,
  cpu_free: i64,
  cpu_total: i64,
  browser_free: i64,
  browser_total: i64,
  slots_per_worker: i64,
}

struct RequirementRow {
  location_id: Uuid,
  kind: String,
  resource: String,
  browser: Option<String>,
  browsers: Vec<String>,
  labels: Vec<String>,
  isolation: String,
  queued: i64,
  offered: i64,
  running: i64,
  oldest_queued_seconds: Option<i64>,
  workers: i64,
  free_slots: i64,
  scalable: bool,
}

/// Each pool's signal, for `location` alone or every pool.
pub async fn signals(db: &sqlx::PgPool, location: Option<Uuid>) -> anyhow::Result<Vec<PoolSignal>> {
  let pools = sqlx::query_as!(
    PoolRow,
    r#"SELECT l.id, l.slug, l.name, l.org_id IS NULL AS "public!",
              pool_desired_minimum(l.minimum_schedule, now()) AS "desired_minimum!",
              count(r.id) FILTER (WHERE r.online) AS "workers!",
              coalesce(sum(r.cpu_free) FILTER (WHERE r.online), 0)::bigint AS "cpu_free!",
              coalesce(sum(r.cpu_total) FILTER (WHERE r.online), 0)::bigint AS "cpu_total!",
              coalesce(sum(r.browser_free) FILTER (WHERE r.online), 0)::bigint AS "browser_free!",
              coalesce(sum(r.browser_total) FILTER (WHERE r.online), 0)::bigint AS "browser_total!",
              greatest(coalesce(round(avg(r.cpu_total) FILTER (WHERE r.cpu_total > 0)), 1), 1)::bigint
                AS "slots_per_worker!"
       FROM locations l
       LEFT JOIN LATERAL (
         SELECT r.id, r.last_seen_at > now() - interval '2 minutes' AND r.goodbye_at IS NULL AS online,
                coalesce((r.capabilities->'slots'->'cpu'->>'free')::int, r.capacity) AS cpu_free,
                coalesce((r.capabilities->'slots'->'cpu'->>'total')::int, r.slots) AS cpu_total,
                coalesce((r.capabilities->'slots'->'browser'->>'free')::int, 0) AS browser_free,
                coalesce((r.capabilities->'slots'->'browser'->>'total')::int, 0) AS browser_total
         FROM runners r WHERE r.location_id = l.id AND r.revoked_at IS NULL
       ) r ON true
       WHERE l.id <> $1 AND ($2::uuid IS NULL OR l.id = $2) AND l.deleted_at IS NULL
       GROUP BY l.id
       ORDER BY l.id"#,
    CONTROL_PLANE_LOCATION,
    location,
  )
  .fetch_all(db)
  .await?;
  let rows = requirements(db, location).await?;
  let now = Utc::now();
  pools
    .into_iter()
    .map(|pool| {
      let id = pool.id;
      assemble(pool, rows.iter().filter(|row| row.location_id == id), now)
    })
    .collect()
}

/// Active work per pool and requirement. Grouping comes first, so matching
/// against the connected workers runs once per requirement set, not per
/// job; the `jobs_active` index keeps finished jobs out of the read.
async fn requirements(db: &sqlx::PgPool, location: Option<Uuid>) -> sqlx::Result<Vec<RequirementRow>> {
  sqlx::query_as!(
    RequirementRow,
    r#"WITH active AS (
         SELECT j.location_id, j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation,
                count(*) FILTER (WHERE j.status = 'queued' AND j.scheduled_at <= now()) AS queued,
                count(*) FILTER (WHERE j.status = 'offered') AS offered,
                count(*) FILTER (WHERE j.status = 'leased') AS running,
                min(j.scheduled_at) FILTER (WHERE j.status = 'queued' AND j.scheduled_at <= now()) AS oldest
         FROM jobs j
         WHERE j.status IN ('queued', 'offered', 'leased') AND ($1::uuid IS NULL OR j.location_id = $1)
         GROUP BY 1, 2, 3, 4, 5, 6, 7
       )
       SELECT a.location_id, a.kind, a.resource, a.browser, a.browsers, a.labels, a.isolation,
              a.queued AS "queued!", a.offered AS "offered!", a.running AS "running!",
              extract(epoch FROM now() - a.oldest)::bigint AS oldest_queued_seconds,
              fit.workers AS "workers!", fit.free_slots AS "free_slots!", known.scalable AS "scalable!"
       FROM active a
       CROSS JOIN LATERAL (
         SELECT count(*) AS workers,
                coalesce(sum(CASE WHEN r.capabilities IS NULL THEN r.capacity
                                  ELSE (r.capabilities->'slots'->a.resource->>'free')::int END), 0)::bigint AS free_slots
         FROM runners r
         WHERE r.location_id = a.location_id AND r.revoked_at IS NULL
           AND r.last_seen_at > now() - interval '2 minutes' AND r.goodbye_at IS NULL
           AND CASE WHEN r.capabilities IS NULL THEN cardinality(a.labels) = 0 AND a.isolation = 'process'
                    ELSE job_fits(r.capabilities, a.kind, a.resource, a.browser, a.browsers, a.labels, a.isolation,
                                  false) END
       ) fit
       CROSS JOIN LATERAL (
         SELECT NOT EXISTS (SELECT 1 FROM runners r WHERE r.location_id = a.location_id AND r.revoked_at IS NULL
                                                       AND r.capabilities IS NOT NULL)
                OR EXISTS (SELECT 1 FROM runners r WHERE r.location_id = a.location_id AND r.revoked_at IS NULL
                             AND CASE WHEN r.capabilities IS NULL THEN cardinality(a.labels) = 0
                                      ELSE job_fits(r.capabilities, a.kind, a.resource, a.browser, a.browsers, a.labels,
                                                    a.isolation, true) END) AS scalable
       ) known
       ORDER BY a.location_id, a.queued + a.offered + a.running DESC"#,
    location,
  )
  .fetch_all(db)
  .await
}

fn assemble<'a>(
  pool: PoolRow,
  rows: impl Iterator<Item = &'a RequirementRow>,
  at: DateTime<Utc>,
) -> anyhow::Result<PoolSignal> {
  let mut requirements = Vec::new();
  for row in rows {
    let unsatisfiable = if row.workers == 0 { row.queued } else { 0 };
    requirements.push(RequirementSignal {
      kind: row.kind.parse()?,
      resource: row.resource.parse()?,
      browser: row.browser.as_deref().map(str::parse).transpose()?,
      browsers: row.browsers.iter().map(|name| name.parse()).collect::<Result<_, _>>()?,
      labels: row.labels.clone(),
      isolation: row.isolation.parse()?,
      queued: row.queued,
      offered: row.offered,
      running: row.running,
      oldest_queued_seconds: row.oldest_queued_seconds,
      workers: row.workers,
      free_slots: row.free_slots,
      unsatisfiable,
      scalable: row.scalable,
    });
  }
  let sum = |field: fn(&RequirementSignal) -> i64| requirements.iter().map(field).sum::<i64>();
  let demand: i64 = requirements
    .iter()
    .map(|r| r.offered + r.running + if r.scalable { r.queued } else { 0 })
    .sum();
  let per_worker = pool.slots_per_worker.max(1);
  let needed = (demand + per_worker - 1) / per_worker;
  Ok(PoolSignal {
    pool_id: pool.id,
    slug: pool.slug,
    name: pool.name,
    public: pool.public,
    at,
    workers: pool.workers,
    slots: Slots {
      cpu: SlotCount {
        free: pool.cpu_free,
        total: pool.cpu_total,
      },
      browser: SlotCount {
        free: pool.browser_free,
        total: pool.browser_total,
      },
    },
    queued: sum(|r| r.queued),
    offered: sum(|r| r.offered),
    running: sum(|r| r.running),
    unsatisfiable: sum(|r| r.unsatisfiable),
    oldest_queued_seconds: requirements.iter().filter_map(|r| r.oldest_queued_seconds).max(),
    desired_minimum: pool.desired_minimum,
    desired_workers: needed.max(i64::from(pool.desired_minimum)),
    requirements,
  })
}

/// One pool's signal, by the location's ID or its slug. A private pool's
/// is its organization's to read; a public pool serves every
/// organization, so only the platform's staff read its signal here (its
/// operators can also scrape `/metrics`).
#[utoipa::path(get, path = "/api/v1/orgs/{org}/locations/{id}/signals", tag = "locations",
  params(("org" = String, Path), ("id" = String, Path, description = "The location's ID or slug")),
  responses((status = 200, body = PoolSignal)))]
async fn signal(
  State(state): State<AppState>,
  access: OrgAccess,
  Path(path): Path<(String, String)>,
) -> ApiResult<Json<PoolSignal>> {
  let (_, key) = path;
  // A slug is unique per owner, so the organization's own location wins
  // over a public one of the same slug.
  let (id, owner) = match Uuid::parse_str(&key) {
    Ok(id) => sqlx::query!(
      "SELECT id, org_id FROM locations WHERE id = $1 AND id <> $2 AND deleted_at IS NULL",
      id,
      CONTROL_PLANE_LOCATION
    )
    .fetch_optional(&state.db)
    .await?
    .map(|row| (row.id, row.org_id)),
    Err(_) => sqlx::query!(
      "SELECT id, org_id FROM locations
       WHERE slug = $1 AND (org_id = $2 OR org_id IS NULL) AND id <> $3 AND deleted_at IS NULL
       ORDER BY org_id IS NULL LIMIT 1",
      key,
      access.org_id,
      CONTROL_PLANE_LOCATION
    )
    .fetch_optional(&state.db)
    .await?
    .map(|row| (row.id, row.org_id)),
  }
  .ok_or(ApiError::NotFound("location"))?;
  match owner {
    Some(org) if org == access.org_id => {},
    Some(_) => return Err(ApiError::NotFound("location")),
    None if matches!(access.actor, Actor::User { is_staff: true, .. }) => {},
    None => {
      return Err(ApiError::Forbidden(
        "a public pool's signal is for the platform's operators",
      ));
    },
  }
  signals(&state.db, Some(id))
    .await?
    .pop()
    .map(Json)
    .ok_or(ApiError::NotFound("location"))
}

fn label(value: &str) -> String {
  value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

fn series(out: &mut String, name: &str, labels: &[(&str, &str)], value: i64) {
  let labels: Vec<String> = labels
    .iter()
    .map(|(key, value)| format!("{key}=\"{}\"", label(value)))
    .collect();
  let _ = writeln!(out, "{name}{{{}}} {value}", labels.join(","));
}

fn header(out: &mut String, name: &str, help: &str) {
  let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
}

/// One requirement series: its labels, and its queued, offered, running and
/// unsatisfiable counts.
struct Series {
  labels: Vec<(&'static str, String)>,
  counts: [i64; 4],
}

/// The requirement series of one pool, the busiest first, with whatever is
/// past the cap summed into one.
fn capped(signal: &PoolSignal) -> Vec<Series> {
  let mut out = Vec::new();
  let mut rest: Option<[i64; 4]> = None;
  for (at, requirement) in signal.requirements.iter().enumerate() {
    let counts = [
      requirement.queued,
      requirement.offered,
      requirement.running,
      requirement.unsatisfiable,
    ];
    if at < MAX_SERIES_PER_POOL {
      out.push(Series {
        labels: vec![
          ("kind", requirement.kind.as_str().to_owned()),
          ("resource", requirement.resource.as_str().to_owned()),
          ("browser", requirement.browser_label()),
          ("labels", requirement.labels.join(",")),
          ("isolation", requirement.isolation.as_str().to_owned()),
        ],
        counts,
      });
    } else {
      let sum = rest.get_or_insert([0; 4]);
      for (total, count) in sum.iter_mut().zip(counts) {
        *total += count;
      }
    }
  }
  if let Some(counts) = rest {
    out.push(Series {
      labels: vec![
        ("kind", "other".to_owned()),
        ("resource", String::new()),
        ("browser", String::new()),
        ("labels", String::new()),
        ("isolation", String::new()),
      ],
      counts,
    });
  }
  out
}

/// Every pool's signal as Prometheus text, appended to the exporter's own.
#[must_use]
pub fn render(signals: &[PoolSignal]) -> String {
  let mut out = String::new();
  let pools: Vec<(String, String)> = signals
    .iter()
    .map(|signal| (signal.pool_id.to_string(), signal.slug.clone()))
    .collect();
  let pool_series = |out: &mut String, name: &str, help: &str, value: &dyn Fn(&PoolSignal) -> i64| {
    header(out, name, help);
    for (signal, (id, slug)) in signals.iter().zip(&pools) {
      series(out, name, &[("pool", id), ("pool_slug", slug)], value(signal));
    }
  };
  pool_series(
    &mut out,
    "ferricheck_pool_workers",
    "Workers that called in within two minutes.",
    &|s| s.workers,
  );
  pool_series(
    &mut out,
    "ferricheck_pool_desired_minimum",
    "The warm floor of workers the pool's minimum schedule asks for now.",
    &|s| i64::from(s.desired_minimum),
  );
  pool_series(
    &mut out,
    "ferricheck_pool_desired_workers",
    "Workers to run the pool's running, offered and queued work, never below its minimum.",
    &|s| s.desired_workers,
  );
  pool_series(
    &mut out,
    "ferricheck_pool_oldest_queued_seconds",
    "How long the pool's longest-waiting due job has waited.",
    &|s| s.oldest_queued_seconds.unwrap_or(0),
  );
  header(
    &mut out,
    "ferricheck_pool_slots",
    "Slots across the pool's connected workers, by resource and state.",
  );
  for (signal, (id, slug)) in signals.iter().zip(&pools) {
    for (resource, count) in [("cpu", signal.slots.cpu), ("browser", signal.slots.browser)] {
      for (state, value) in [("free", count.free), ("total", count.total)] {
        series(
          &mut out,
          "ferricheck_pool_slots",
          &[
            ("pool", id),
            ("pool_slug", slug),
            ("resource", resource),
            ("state", state),
          ],
          value,
        );
      }
    }
  }
  header(
    &mut out,
    "ferricheck_pool_jobs",
    "Active jobs at the pool by requirement and state.",
  );
  let mut unsatisfiable = String::new();
  header(
    &mut unsatisfiable,
    "ferricheck_pool_unsatisfiable_jobs",
    "Queued jobs no connected worker of the pool can run, by requirement.",
  );
  for (signal, (id, slug)) in signals.iter().zip(&pools) {
    for Series { labels, counts } in capped(signal) {
      let mut all: Vec<(&str, &str)> = vec![("pool", id), ("pool_slug", slug)];
      all.extend(labels.iter().map(|(key, value)| (*key, value.as_str())));
      for (state, value) in [("queued", counts[0]), ("offered", counts[1]), ("running", counts[2])] {
        let mut with_state = all.clone();
        with_state.push(("state", state));
        series(&mut out, "ferricheck_pool_jobs", &with_state, value);
      }
      series(
        &mut unsatisfiable,
        "ferricheck_pool_unsatisfiable_jobs",
        &all,
        counts[3],
      );
    }
  }
  out.push_str(&unsatisfiable);
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  fn requirement(labels: &[&str], queued: i64) -> RequirementSignal {
    RequirementSignal {
      kind: JobKind::Suite,
      resource: Resource::Browser,
      browser: Some(BrowserName::Chromium),
      browsers: Vec::new(),
      labels: labels.iter().map(|label| (*label).to_owned()).collect(),
      isolation: Isolation::Process,
      queued,
      offered: 0,
      running: 1,
      oldest_queued_seconds: Some(5),
      workers: 0,
      free_slots: 0,
      unsatisfiable: queued,
      scalable: true,
    }
  }

  #[test]
  fn series_per_pool_are_capped() {
    let requirements: Vec<RequirementSignal> = (0..40).map(|n| requirement(&[&format!("l{n}")], 2)).collect();
    let signal = PoolSignal {
      pool_id: Uuid::nil(),
      slug: "eu \"pool\"".to_owned(),
      name: "EU".to_owned(),
      public: true,
      at: Utc::now(),
      workers: 0,
      slots: Slots::default(),
      queued: 80,
      offered: 0,
      running: 40,
      unsatisfiable: 80,
      oldest_queued_seconds: Some(5),
      desired_minimum: 2,
      desired_workers: 120,
      requirements,
    };
    let text = render(&[signal]);
    let jobs = text
      .lines()
      .filter(|line| line.starts_with("ferricheck_pool_jobs{") && line.contains("state=\"queued\""))
      .count();
    assert_eq!(jobs, MAX_SERIES_PER_POOL + 1);
    assert!(text.contains("kind=\"other\""));
    let other = text
      .lines()
      .find(|line| line.contains("kind=\"other\"") && line.contains("state=\"queued\""))
      .unwrap();
    assert!(
      other.ends_with(&format!(" {}", 2 * (40 - MAX_SERIES_PER_POOL))),
      "{other}"
    );
    assert!(text.contains("pool_slug=\"eu \\\"pool\\\"\""));
    assert!(text.contains("# TYPE ferricheck_pool_desired_workers gauge"));
  }
}
