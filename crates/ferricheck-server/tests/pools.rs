#![cfg(test)]

//! Operating pools: the autoscaling signal of a pool and its Prometheus
//! series, warm floors by schedule, and metering from job lifecycles,
//! including work the platform lost and the meter running twice or on two
//! replicas at once.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, DurationRound, Utc};
use common::TestApp;
use ferricheck_server::engine::metering::{accrue_jobs, close_hour, meter};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Place {
  app: TestApp,
  cookie: String,
  slug: String,
  org: Uuid,
  location: Uuid,
  runner: String,
}

async fn place(pool: PgPool) -> Place {
  let app = TestApp::new(pool);
  let (cookie, slug) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &slug).await;
  let org = sqlx::query_scalar!("SELECT id FROM organizations WHERE slug = $1", slug)
    .fetch_one(&app.state.db)
    .await
    .unwrap();
  Place {
    app,
    cookie,
    slug,
    org,
    location: location.parse().unwrap(),
    runner,
  }
}

impl Place {
  /// A job at `location` in `status`, needing `browser` when given.
  async fn job(&self, location: Uuid, status: &str, browser: Option<&str>) -> Uuid {
    sqlx::query_scalar!(
      "INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, status, resource, browser, scheduled_at,
                         leased_at)
       VALUES ($1, (SELECT p.id FROM projects p WHERE p.org_id = $1 ORDER BY p.created_at LIMIT 1), $2, 'trial', 'manual', '{}', $3, $4, $5, now() - interval '90 seconds',
               CASE WHEN $3 = 'leased' THEN now() END)
       RETURNING id",
      self.org,
      location,
      status,
      if browser.is_some() { "browser" } else { "cpu" },
      browser,
    )
    .fetch_one(&self.app.state.db)
    .await
    .unwrap()
  }

  async fn sql(&self, statement: &'static str, job: Uuid) {
    sqlx::query(statement)
      .bind(job)
      .execute(&self.app.state.db)
      .await
      .unwrap();
  }

  async fn advertise(&self) {
    let claimed = self
      .app
      .post(
        "/runner/v1/claim",
        &self.runner,
        json!({ "capacity": 3, "waitMs": 0, "version": "test", "protocol": 5, "capabilities": {
          "kinds": ["run", "trial", "suite"], "browsers": [{ "name": "chromium", "version": "1.0" }],
          "browsersProbed": true, "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
          "slots": { "cpu": { "total": 4, "free": 3 }, "browser": { "total": 2, "free": 1 } } } }),
      )
      .await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    assert!(claimed.body["offers"].as_array().is_none_or(Vec::is_empty));
  }

  async fn patch_location(&self, location: Uuid, body: Value) -> common::Response {
    self
      .app
      .request(
        Method::PATCH,
        &format!("/api/v1/orgs/{}/locations/{location}", self.slug),
        Some(&self.cookie),
        Some(body),
      )
      .await
  }
}

fn always(workers: u32) -> Value {
  json!({ "minimumSchedule": { "timezone": "UTC",
          "windows": [{ "days": [1, 2, 3, 4, 5, 6, 7], "start": "00:00", "end": "24:00", "workers": workers }] } })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_pools_signal_counts_work_by_requirement_and_what_no_worker_can_run(pool: PgPool) {
  let place = place(pool).await;
  place.advertise().await;
  for _ in 0..3 {
    place.job(place.location, "queued", Some("chromium")).await;
  }
  for _ in 0..2 {
    place.job(place.location, "queued", Some("firefox")).await;
  }
  place.job(place.location, "offered", Some("chromium")).await;
  place.job(place.location, "leased", None).await;
  place.job(place.location, "leased", None).await;
  let finished = place.job(place.location, "leased", None).await;
  place
    .sql("UPDATE jobs SET status = 'done' WHERE id = $1", finished)
    .await;
  let patched = place.patch_location(place.location, always(1)).await;
  assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
  assert_eq!(patched.body["desiredMinimum"], 1);

  let signal = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/locations/{}/signals", place.slug, place.location),
      &place.cookie,
    )
    .await;
  assert_eq!(signal.status, StatusCode::OK, "{}", signal.body);
  let body = &signal.body;
  assert_eq!(body["workers"], 1);
  assert_eq!(
    body["slots"],
    json!({ "cpu": { "free": 3, "total": 4 }, "browser": { "free": 1, "total": 2 } })
  );
  assert_eq!(
    (body["queued"].clone(), body["offered"].clone(), body["running"].clone()),
    (json!(5), json!(1), json!(2))
  );
  assert_eq!(body["unsatisfiable"], 2, "nothing connected launches Firefox");
  assert!(body["oldestQueuedSeconds"].as_i64().unwrap() >= 89);
  assert_eq!(body["desiredMinimum"], 1);
  // Three Chromium jobs waiting, one offered, two running, at four slots a
  // worker: two workers. Firefox work no worker here ever ran does not count.
  assert_eq!(body["desiredWorkers"], 2);
  let firefox = body["requirements"]
    .as_array()
    .unwrap()
    .iter()
    .find(|r| r["browser"] == "firefox")
    .unwrap();
  assert_eq!(
    (firefox["workers"].clone(), firefox["scalable"].clone()),
    (json!(0), json!(false))
  );
  let chromium = body["requirements"]
    .as_array()
    .unwrap()
    .iter()
    .find(|r| r["browser"] == "chromium")
    .unwrap();
  let by_slug = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/locations/office/signals", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(by_slug.status, StatusCode::OK, "{}", by_slug.body);
  assert_eq!(
    by_slug.body["poolId"],
    place.location.to_string(),
    "the slug names the same pool"
  );
  assert_eq!(by_slug.body["queued"], body["queued"]);
  assert_eq!(chromium["freeSlots"], 1);
  assert_eq!(chromium["queued"], 3);
  assert_eq!(chromium["offered"], 1);

  let floor = place.patch_location(place.location, always(5)).await;
  assert_eq!(floor.status, StatusCode::OK);
  let signals = ferricheck_server::api::signals::signals(&place.app.state.db, None)
    .await
    .unwrap();
  let text = ferricheck_server::api::signals::render(&signals);
  let pool = format!("pool=\"{}\",pool_slug=\"office\"", place.location);
  assert!(
    text.contains(&format!("ferricheck_pool_desired_workers{{{pool}}} 5")),
    "{text}"
  );
  assert!(text.contains(&format!("ferricheck_pool_desired_minimum{{{pool}}} 5")));
  assert!(text.contains(&format!(
    "ferricheck_pool_unsatisfiable_jobs{{{pool},kind=\"trial\",resource=\"browser\",browser=\"firefox\",labels=\"\",isolation=\"process\"}} 2"
  )));
  assert!(text.contains(&format!(
    "ferricheck_pool_slots{{{pool},resource=\"cpu\",state=\"free\"}} 3"
  )));
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn minimum_schedules_follow_their_time_zone_and_are_checked(pool: PgPool) {
  let place = place(pool).await;
  let schedule = json!({ "timezone": "Europe/Berlin", "windows": [
    { "days": [1, 2, 3, 4, 5], "start": "08:00", "end": "18:00", "workers": 4 },
    { "days": [4], "start": "09:00", "end": "10:00", "workers": 6 },
  ] });
  let at = |moment: &str| {
    let db = place.app.state.db.clone();
    let schedule = schedule.clone();
    let moment: DateTime<Utc> = moment.parse().unwrap();
    async move {
      sqlx::query_scalar!(r#"SELECT pool_desired_minimum($1, $2) AS "n!""#, schedule, moment)
        .fetch_one(&db)
        .await
        .unwrap()
    }
  };
  // 2026-10-22 is a Thursday; Berlin is two hours ahead in October.
  assert_eq!(at("2026-10-22T07:30:00Z").await, 6);
  assert_eq!(at("2026-10-22T05:59:00Z").await, 0, "before eight in Berlin");
  assert_eq!(at("2026-10-22T12:00:00Z").await, 4);
  assert_eq!(at("2026-10-24T12:00:00Z").await, 0, "a Saturday");

  let unknown = place
    .patch_location(
      place.location,
      json!({ "minimumSchedule": { "timezone": "Mars/Olympus", "windows": [] } }),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
  let backwards = place
    .patch_location(
      place.location,
      json!({ "minimumSchedule": { "timezone": "UTC",
              "windows": [{ "days": [1], "start": "18:00", "end": "08:00", "workers": 1 }] } }),
    )
    .await;
  assert_eq!(backwards.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", backwards.body);
  let saved = place
    .patch_location(place.location, json!({ "minimumSchedule": schedule }))
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  assert_eq!(saved.body["minimumSchedule"]["timezone"], "Europe/Berlin");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_public_pools_signal_is_for_the_platforms_staff(pool: PgPool) {
  let place = place(pool).await;
  place.app.make_staff(&place.cookie).await;
  let public = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/locations", place.slug),
      &place.cookie,
      json!({ "name": "EU West", "public": true }),
    )
    .await;
  assert_eq!(
    public.status,
    StatusCode::CREATED,
    "staff add public pools: {}",
    public.body
  );
  let id = public.body["id"].as_str().unwrap();
  let staff = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/locations/{id}/signals", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(staff.status, StatusCode::OK, "{}", staff.body);
  assert_eq!(staff.body["public"], true);
  let (other, other_slug) = place.app.signup("bob@example.com", "Globex").await;
  let refused = place
    .app
    .get(&format!("/api/v1/orgs/{other_slug}/locations/{id}/signals"), &other)
    .await;
  assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
  let private = place
    .app
    .get(
      &format!("/api/v1/orgs/{other_slug}/locations/{}/signals", place.location),
      &other,
    )
    .await;
  assert_eq!(private.status, StatusCode::NOT_FOUND, "another organization's pool");
  let private = place
    .app
    .get(&format!("/api/v1/orgs/{other_slug}/locations/office/signals"), &other)
    .await;
  assert_eq!(
    private.status,
    StatusCode::NOT_FOUND,
    "another organization's pool, by slug"
  );
  let refused = place
    .app
    .get(&format!("/api/v1/orgs/{other_slug}/locations/eu-west/signals"), &other)
    .await;
  assert_eq!(
    refused.status,
    StatusCode::FORBIDDEN,
    "a public pool, by slug: {}",
    refused.body
  );
  let staff = place
    .app
    .get(
      &format!("/api/v1/orgs/{}/locations/eu-west/signals", place.slug),
      &place.cookie,
    )
    .await;
  assert_eq!(staff.status, StatusCode::OK, "{}", staff.body);
}

async fn usage(place: &Place) -> Vec<(String, bool, i64, i64, i64)> {
  sqlx::query!(
    r#"SELECT kind, public, sum(jobs)::bigint AS "jobs!", sum(worker_ms)::bigint AS "worker_ms!",
              sum(platform_jobs)::bigint AS "platform!"
       FROM usage_hourly WHERE org_id = $1 GROUP BY kind, public ORDER BY kind, public"#,
    place.org
  )
  .fetch_all(&place.app.state.db)
  .await
  .unwrap()
  .into_iter()
  .map(|row| (row.kind, row.public, row.jobs, row.worker_ms, row.platform))
  .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_meter_bills_the_delivery_that_ran_and_never_the_platforms_retries(pool: PgPool) {
  let place = place(pool).await;
  place.app.make_staff(&place.cookie).await;
  let public = place
    .app
    .post(
      &format!("/api/v1/orgs/{}/locations", place.slug),
      &place.cookie,
      json!({ "name": "EU West", "public": true }),
    )
    .await;
  let public: Uuid = public.body["id"].as_str().unwrap().parse().unwrap();

  // Leased, lost with its runner (the reaper forgets when it started),
  // leased again and finished: only the second delivery's two minutes.
  let redelivered = place.job(public, "queued", Some("chromium")).await;
  place
    .sql(
      "UPDATE jobs SET status = 'leased', leased_at = now() - interval '10 minutes', delivery = 1 WHERE id = $1",
      redelivered,
    )
    .await;
  place
    .sql(
      "UPDATE jobs SET status = 'queued', leased_at = NULL WHERE id = $1",
      redelivered,
    )
    .await;
  place
    .sql(
      "UPDATE jobs SET status = 'leased', leased_at = now() - interval '2 minutes', delivery = 2 WHERE id = $1",
      redelivered,
    )
    .await;
  place
    .sql("UPDATE jobs SET status = 'done' WHERE id = $1", redelivered)
    .await;

  // Lost a third time: the reaper calls it off as the platform's failure.
  let abandoned = place.job(public, "queued", None).await;
  place
    .sql(
      "UPDATE jobs SET status = 'leased', leased_at = now() - interval '5 minutes', delivery = 3,
                       lease_until = now() - interval '1 second' WHERE id = $1",
      abandoned,
    )
    .await;
  ferricheck_server::engine::scheduler::reap(&place.app.state)
    .await
    .unwrap();
  let flagged = sqlx::query_scalar!("SELECT platform_error FROM jobs WHERE id = $1", abandoned)
    .fetch_one(&place.app.state.db)
    .await
    .unwrap();
  assert!(flagged, "a job the platform lost is marked so");

  // Called off before any runner took it: nothing to bill.
  let unstarted = place.job(place.location, "queued", None).await;
  place
    .sql("UPDATE jobs SET status = 'cancelled' WHERE id = $1", unstarted)
    .await;

  meter(&place.app.state).await.unwrap();
  let rows = usage(&place).await;
  assert_eq!(rows.len(), 1, "{rows:?}");
  let (kind, on_public, jobs, worker_ms, platform) = rows[0].clone();
  assert_eq!((kind.as_str(), on_public, jobs, platform), ("trial", true, 1, 1));
  assert!(
    (119_000..=125_000).contains(&worker_ms),
    "two minutes, not twelve: {worker_ms}"
  );

  meter(&place.app.state).await.unwrap();
  assert_eq!(usage(&place).await, rows, "metering again changes nothing");

  let metered = place
    .app
    .get(&format!("/api/v1/orgs/{}/usage/metered", place.slug), &place.cookie)
    .await;
  assert_eq!(metered.status, StatusCode::OK, "{}", metered.body);
  assert_eq!(metered.body["publicJobs"], 1);
  assert_eq!(metered.body["platformJobs"], 1);
  assert_eq!(metered.body["publicWorkerSeconds"], worker_ms / 1000);
  assert_eq!(
    metered.body["maxSessions"],
    ferricheck_server::cloud::QuotaPolicy::cloud(90)
      .limits("free")
      .max_sessions
  );
  assert_eq!(metered.body["pools"][0]["slug"], "eu-west");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn replicas_metering_at_once_count_every_job_once(pool: PgPool) {
  let place = place(pool).await;
  for _ in 0..60 {
    let job = place.job(place.location, "leased", None).await;
    place
      .sql(
        "UPDATE jobs SET leased_at = now() - interval '1 minute', status = 'done' WHERE id = $1",
        job,
      )
      .await;
  }
  let state = &place.app.state;
  let (a, b, c) = tokio::join!(accrue_jobs(state), accrue_jobs(state), meter(state));
  c.unwrap();
  assert!(a.unwrap() + b.unwrap() <= 60);
  let rows = usage(&place).await;
  assert_eq!(rows.len(), 1, "{rows:?}");
  assert_eq!(rows[0].2, 60, "every job once");
  assert!((60 * 59_000..=60 * 65_000).contains(&rows[0].3), "{}", rows[0].3);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn closing_an_hour_records_its_concurrency_and_results_once(pool: PgPool) {
  let place = place(pool).await;
  let hour = (Utc::now() - Duration::hours(3))
    .duration_trunc(Duration::hours(1))
    .unwrap();
  let at = |minutes: i64| hour + Duration::minutes(minutes);
  for (start, end, kind) in [
    (10, 40, "trial"),
    (20, 50, "trial"),
    (35, 55, "session"),
    (50, 58, "session"),
  ] {
    let job = place.job(place.location, "leased", None).await;
    sqlx::query("UPDATE jobs SET status = 'done', kind = $2 WHERE id = $1")
      .bind(job)
      .bind(kind)
      .execute(&place.app.state.db)
      .await
      .unwrap();
    sqlx::query("UPDATE jobs SET leased_at = $2, finished_at = $3 WHERE id = $1")
      .bind(job)
      .bind(at(start))
      .bind(at(end))
      .execute(&place.app.state.db)
      .await
      .unwrap();
  }
  ferricheck_server::engine::maintenance::ensure_partitions(&place.app.state)
    .await
    .unwrap();
  sqlx::query(
    "INSERT INTO runs (id, org_id, check_id, trigger, status, started_at, duration_ms)
     VALUES (uuid_floor($2), $1, $3, 'schedule', 'passed', $2, 10)",
  )
  .bind(place.org)
  .bind(at(30))
  .bind(Uuid::now_v7())
  .execute(&place.app.state.db)
  .await
  .unwrap();
  sqlx::query("INSERT INTO usage_hours (hour) VALUES ($1), ($2)")
    .bind(hour)
    .bind(hour + Duration::hours(1))
    .execute(&place.app.state.db)
    .await
    .unwrap();

  let state = &place.app.state;
  let (a, b) = tokio::join!(close_hour(state), close_hour(state));
  let mut closed: Vec<DateTime<Utc>> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
  closed.sort();
  assert_eq!(
    closed,
    vec![hour, hour + Duration::hours(1)],
    "each hour by one replica"
  );
  let read = || async {
    let pool = sqlx::query!(
      "SELECT peak_slots, slot_ms FROM usage_pool_hourly WHERE org_id = $1 AND hour = $2",
      place.org,
      hour
    )
    .fetch_one(&place.app.state.db)
    .await
    .unwrap();
    let org = sqlx::query!(
      "SELECT runs, peak_sessions FROM usage_org_hourly WHERE org_id = $1 AND hour = $2",
      place.org,
      hour
    )
    .fetch_one(&place.app.state.db)
    .await
    .unwrap();
    (pool.peak_slots, pool.slot_ms, org.runs, org.peak_sessions)
  };
  // Between 35 and 40 three jobs hold a slot; the two sessions overlap
  // from 50 to 55.
  let expected = (3, (30 + 30 + 20 + 8) * 60_000, 1, 2);
  assert_eq!(read().await, expected);

  sqlx::query("UPDATE usage_hours SET closed_at = NULL WHERE hour = $1")
    .bind(hour)
    .execute(&place.app.state.db)
    .await
    .unwrap();
  assert_eq!(close_hour(state).await.unwrap(), Some(hour));
  assert_eq!(read().await, expected, "closing an hour again replaces it");
  while close_hour(state).await.unwrap().is_some() {}
  assert_eq!(read().await, expected);
}
