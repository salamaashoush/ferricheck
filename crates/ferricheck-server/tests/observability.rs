//! Run provenance, trace correlation, OTLP export, private-location TLS
//! defaults and location health alerts.
#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use common::TestApp;
use ferricheck_runner::RunnerConfig;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let address = listener.local_addr().unwrap();
  tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
  address
}

async fn eventually<F, Fut>(what: &str, mut probe: F) -> Value
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = Option<Value>>,
{
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  loop {
    if let Some(value) = probe().await {
      return value;
    }
    assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

async fn receiver(status: StatusCode) -> (SocketAddr, mpsc::UnboundedReceiver<(HeaderMap, Value)>) {
  let (sender, receiver) = mpsc::unbounded_channel();
  let handler = move |headers: HeaderMap, body: Bytes| {
    let sender = sender.clone();
    async move {
      let _ = sender.send((headers, serde_json::from_slice(&body).unwrap_or(Value::Null)));
      status
    }
  };
  let address = serve(
    Router::new()
      .route("/v1/traces", post(handler.clone()))
      .route("/hook", post(handler)),
  )
  .await;
  (address, receiver)
}

struct Setup {
  app: TestApp,
  cookie: String,
  org: String,
  location: String,
  runner: String,
  check: String,
}

/// An organization with a private location, its runner, and one check
/// there; `secrets` are created first, for the check to reference.
async fn setup(pool: PgPool, kind: &str, config: Value, secrets: &[(&str, &str)]) -> Setup {
  let app = TestApp::new(pool);
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner) = app.location(&cookie, &org).await;
  for (name, value) in secrets {
    let created = app
      .post(
        &format!("/api/v1/orgs/{org}/variables"),
        &cookie,
        json!({ "kind": "secret", "name": name, "value": value }),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  }
  let created = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "API health", "kind": kind, "config": config,
              "intervalSeconds": 300, "locations": [location] }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let check = created.body["id"].as_str().unwrap().to_owned();
  Setup {
    app,
    cookie,
    org,
    location,
    runner,
    check,
  }
}

impl Setup {
  /// Queues a run, claims it as the runner, reporting the builds given,
  /// and starts it.
  async fn claim(&self, claim: Value) -> Claimed {
    let batch = self
      .app
      .post(
        &format!("/api/v1/orgs/{}/projects/web/batches", self.org),
        &self.cookie,
        json!({ "checks": [self.check] }),
      )
      .await;
    assert_eq!(batch.status, StatusCode::ACCEPTED, "{}", batch.body);
    let claimed = self.app.post("/runner/v1/claim", &self.runner, claim).await;
    assert_eq!(claimed.status, StatusCode::OK, "{}", claimed.body);
    let offers = claimed.body["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 1, "{}", claimed.body);
    let token = offers[0]["token"].as_str().unwrap().to_owned();
    let id = offers[0]["id"].as_str().unwrap();
    let job = self
      .app
      .post(&format!("/runner/v1/jobs/{id}/ack"), &token, json!({}))
      .await;
    assert_eq!(job.status, StatusCode::OK, "{}", job.body);
    Claimed {
      job: job.body,
      token,
      queued: claimed.body["queued"].clone(),
    }
  }

  async fn observability(&self, settings: Value) -> Value {
    let response = self
      .app
      .request(
        Method::PUT,
        &format!("/api/v1/orgs/{}/observability", self.org),
        Some(&self.cookie),
        Some(settings),
      )
      .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    response.body
  }

  async fn report(&self, claimed: &Claimed, report: Value) -> Value {
    let job = claimed.job["id"].as_str().unwrap();
    let reported = self
      .app
      .post(&format!("/runner/v1/jobs/{job}/report"), &claimed.token, report)
      .await;
    assert_eq!(reported.status, StatusCode::NO_CONTENT, "{}", reported.body);
    let run: (uuid::Uuid,) = sqlx::query_as("SELECT id FROM runs WHERE job_id = $1::uuid")
      .bind(job)
      .fetch_one(&self.app.state.db)
      .await
      .unwrap();
    let run = self
      .app
      .get(
        &format!("/api/v1/orgs/{}/projects/web/runs/{}", self.org, run.0),
        &self.cookie,
      )
      .await;
    assert_eq!(run.status, StatusCode::OK, "{}", run.body);
    run.body
  }
}

/// A job the runner started, with the token it acts on it with.
struct Claimed {
  job: Value,
  token: String,
  queued: Value,
}

fn claim_as(version: &str) -> Value {
  json!({
    "capacity": 4, "waitMs": 0, "version": version, "protocol": common::PROTOCOL,
    "capabilities": {
      "kinds": ["run", "trial"],
      "ferridriver": "0.5.0 (5235a169a, stable, x86_64-unknown-linux-gnu)",
      "browsers": [{ "name": "chromium", "version": "155.0.8059.85" }],
      "browsersProbed": true, "os": "linux", "arch": "x86_64", "labels": [], "isolation": "process",
      "slots": { "cpu": { "total": 16, "free": 4 }, "browser": { "total": 4, "free": 4 } },
    },
  })
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runs_keep_what_ran_them_and_link_their_trace(pool: PgPool) {
  let s = setup(pool, "http", json!({ "url": "https://example.com/health" }), &[]).await;
  s.observability(json!({
    "tracePropagation": true,
    "traceState": "acme=synthetic",
    "traceUrlTemplate": "https://tracing.example.com/trace/{traceId}",
  }))
  .await;

  let claimed = s.claim(claim_as("0.0.9")).await;
  let job = &claimed.job;
  let trace = &job["trace"];
  let trace_id = trace["traceId"].as_str().unwrap().to_owned();
  assert_eq!(trace_id.len(), 32, "{trace}");
  assert_eq!(trace["spanId"].as_str().unwrap().len(), 16);
  assert_eq!(trace["state"], "acme=synthetic");
  assert_eq!(claimed.queued, 0, "the one queued job was taken");

  let run = s
    .report(
      &claimed,
      json!({ "status": "passed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 80, "trace": trace,
              "browser": { "name": "chromium", "version": "155.0.8059.85" } }),
    )
    .await;
  let provenance = &run["provenance"];
  assert_eq!(provenance["runnerName"], "runner-1", "{run}");
  assert_eq!(provenance["runnerVersion"], "0.0.9");
  assert_eq!(
    provenance["ferridriverVersion"],
    "0.5.0 (5235a169a, stable, x86_64-unknown-linux-gnu)"
  );
  assert_eq!(provenance["browserName"], "chromium");
  assert_eq!(provenance["browserVersion"], "155.0.8059.85");
  assert_eq!(run["trace"]["traceId"], trace_id.as_str());
  assert_eq!(
    run["trace"]["url"],
    format!("https://tracing.example.com/trace/{trace_id}")
  );

  // Jobs are purged two days after they finish and runners get revoked;
  // the run still says what ran it.
  sqlx::query("DELETE FROM jobs").execute(&s.app.state.db).await.unwrap();
  let runners = s
    .app
    .get(
      &format!("/api/v1/orgs/{}/locations/{}/runners", s.org, s.location),
      &s.cookie,
    )
    .await;
  let runner = &runners.body["items"][0];
  assert_eq!(runner["outdated"], true, "{runner}");
  assert_eq!(runner["slots"], 16);
  assert_eq!(runner["browsers"][0]["version"], "155.0.8059.85");
  let revoked = s
    .app
    .request(
      Method::DELETE,
      &format!("/api/v1/orgs/{}/runners/{}", s.org, runner["id"].as_str().unwrap()),
      Some(&s.cookie),
      None,
    )
    .await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT);
  let again = s
    .app
    .get(
      &format!(
        "/api/v1/orgs/{}/projects/web/runs/{}",
        s.org,
        run["id"].as_str().unwrap()
      ),
      &s.cookie,
    )
    .await;
  assert_eq!(again.body["provenance"], *provenance);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn trace_propagation_can_be_turned_off(pool: PgPool) {
  let s = setup(pool, "http", json!({ "url": "https://example.com/health" }), &[]).await;
  let first = s.claim(claim_as("0.1.0")).await;
  assert!(first.job["trace"].is_object(), "on by default");
  s.observability(json!({ "tracePropagation": false })).await;
  let second = s.claim(claim_as("0.1.0")).await;
  assert!(second.job.get("trace").is_none(), "{}", second.job);

  let bad = s
    .app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{}/observability", s.org),
      Some(&s.cookie),
      Some(json!({ "tracePropagation": true, "traceUrlTemplate": "https://tracing.example.com/" })),
    )
    .await;
  assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(bad.body["error"]["field"], "traceUrlTemplate");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn a_private_locations_tls_defaults_travel_with_its_jobs(pool: PgPool) {
  let s = setup(
    pool,
    "http",
    json!({ "url": "https://intranet.example.com/health",
            "tls": { "clientCert": "{{CHECK_CERT}}", "clientKey": "{{CHECK_KEY}}" } }),
    &[
      (
        "CHECK_CERT",
        "-----BEGIN CERTIFICATE-----\ncert\n-----END CERTIFICATE-----",
      ),
      (
        "CHECK_KEY",
        "-----BEGIN PRIVATE KEY-----\nkey\n-----END PRIVATE KEY-----",
      ),
      ("UNRELATED", "never sent"),
    ],
  )
  .await;
  let location = format!("/api/v1/orgs/{}/locations/{}", s.org, s.location);
  let unknown = s
    .app
    .request(
      Method::PATCH,
      &location,
      Some(&s.cookie),
      Some(json!({ "tls": { "caBundle": "{{CORP_CA}}" } })),
    )
    .await;
  assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", unknown.body);
  assert_eq!(unknown.body["error"]["field"], "tls");

  let created = s
    .app
    .post(
      &format!("/api/v1/orgs/{}/variables", s.org),
      &s.cookie,
      json!({ "kind": "secret", "name": "CORP_CA", "value": "-----BEGIN CERTIFICATE-----\nca\n-----END CERTIFICATE-----" }),
    )
    .await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let updated = s
    .app
    .request(
      Method::PATCH,
      &location,
      Some(&s.cookie),
      Some(json!({ "tls": { "caBundle": " {{CORP_CA}} " }, "offlineAlertMinutes": 5 })),
    )
    .await;
  assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
  assert_eq!(updated.body["tls"]["caBundle"], "{{CORP_CA}}");
  assert_eq!(updated.body["offlineAlertMinutes"], 5);

  let claimed = s.claim(claim_as("0.1.0")).await;
  let job = &claimed.job;
  let tls = &job["task"]["config"]["tls"];
  assert_eq!(tls["caBundle"], "{{CORP_CA}}", "{job}");
  assert_eq!(tls["clientCert"], "{{CHECK_CERT}}", "the check's own certificate wins");
  let mut names: Vec<&str> = job["env"]
    .as_array()
    .unwrap()
    .iter()
    .map(|var| var["name"].as_str().unwrap())
    .collect();
  names.sort_unstable();
  assert_eq!(names, ["CHECK_CERT", "CHECK_KEY", "CORP_CA"]);

  let off = s
    .app
    .request(
      Method::PATCH,
      &location,
      Some(&s.cookie),
      Some(json!({ "offlineAlertMinutes": null })),
    )
    .await;
  assert_eq!(off.status, StatusCode::OK, "{}", off.body);
  assert!(off.body["offlineAlertMinutes"].is_null());
  assert_eq!(off.body["tls"]["caBundle"], "{{CORP_CA}}", "an absent field is kept");
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runs_are_exported_as_spans_through_the_outbox(pool: PgPool) {
  let s = setup(pool, "http", json!({ "url": "https://example.com/health" }), &[]).await;
  let (collector, mut spans) = receiver(StatusCode::OK).await;
  let settings = s
    .observability(json!({
      "tracePropagation": true,
      "otlp": { "endpoint": format!("http://127.0.0.1:{}", collector.port()), "headers": { "X-Api-Key": "k-123" } },
    }))
    .await;
  assert_eq!(settings["otlp"]["headerNames"], json!(["x-api-key"]));
  assert!(!settings.to_string().contains("k-123"), "header values are write-only");

  let claimed = s.claim(claim_as("0.1.0")).await;
  let job = &claimed.job;
  s.report(
    &claimed,
    json!({ "status": "failed", "startedAt": "2026-10-22T10:00:00Z", "durationMs": 120,
            "error": "Expected status code equals 200, got 503", "trace": job["trace"],
            "detail": { "timings": { "dnsMs": 2, "connectMs": 5, "tlsMs": 9, "firstByteMs": 90, "totalMs": 120 } } }),
  )
  .await;
  assert_eq!(
    ferricheck_server::notify::deliver_due(&s.app.state).await.unwrap(),
    2,
    "the run's span, and the incident it opened paging the owners and admins through the fallback route"
  );
  let (headers, body) = spans.recv().await.unwrap();
  assert_eq!(headers["x-api-key"], "k-123");
  let span = &body["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
  assert_eq!(span["traceId"], job["trace"]["traceId"], "{body}");
  assert_eq!(span["spanId"], job["trace"]["spanId"]);
  assert_eq!(span["name"], "API health");
  assert_eq!(span["status"]["code"], 2);
  let attributes = span["attributes"].to_string();
  for expected in [
    r#"{"key":"ferricheck.location.slug","value":{"stringValue":"office"}}"#,
    r#"{"key":"ferricheck.run.status","value":{"stringValue":"failed"}}"#,
    r#"{"key":"ferricheck.timing.first_byte_ms","value":{"intValue":"90"}}"#,
  ] {
    assert!(attributes.contains(expected), "{expected} in {attributes}");
  }
  let shown = s
    .app
    .get(&format!("/api/v1/orgs/{}/observability", s.org), &s.cookie)
    .await;
  assert_eq!(shown.body["otlp"]["lastExport"]["status"], "sent");

  // A collector that refuses the span for good is not retried.
  let (refusing, mut refused) = receiver(StatusCode::BAD_REQUEST).await;
  s.observability(json!({
    "tracePropagation": true,
    "otlp": { "endpoint": format!("http://127.0.0.1:{}/v1/traces", refusing.port()) },
  }))
  .await;
  let claimed = s.claim(claim_as("0.1.0")).await;
  s.report(
    &claimed,
    json!({ "status": "passed", "startedAt": "2026-10-22T10:05:00Z", "durationMs": 80 }),
  )
  .await;
  ferricheck_server::notify::deliver_due(&s.app.state).await.unwrap();
  let (headers, _) = refused.recv().await.unwrap();
  assert_eq!(headers["x-api-key"], "k-123", "omitting the headers keeps them");
  let shown = s
    .app
    .get(&format!("/api/v1/orgs/{}/observability", s.org), &s.cookie)
    .await;
  assert_eq!(shown.body["otlp"]["lastExport"]["status"], "failed", "{}", shown.body);
  assert_eq!(shown.body["otlp"]["lastExport"]["attempts"], 1);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn location_health_alerts_go_to_the_infrastructure_routes_or_the_admins(pool: PgPool) {
  let s = setup(pool, "http", json!({ "url": "https://example.com/health" }), &[]).await;
  let state = s.app.state.clone();
  let health = || ferricheck_server::engine::locations::check_locations(&state);
  let pending = |event: &'static str| {
    let db = s.app.state.db.clone();
    async move {
      sqlx::query_as::<_, (Option<uuid::Uuid>,)>(
        "SELECT channel_id FROM notifications WHERE event = $1 AND status = 'pending'",
      )
      .bind(event)
      .fetch_all(&db)
      .await
      .unwrap()
    }
  };

  assert_eq!(
    health().await.unwrap(),
    0,
    "a runner that never connected is still being set up"
  );
  let claimed = s.app.post("/runner/v1/claim", &s.runner, claim_as("0.0.1")).await;
  assert_eq!(claimed.status, StatusCode::OK);
  assert_eq!(health().await.unwrap(), 1, "an old runner is reported");
  assert_eq!(pending("runner.outdated").await, [(None,)], "to the admins by default");
  assert_eq!(health().await.unwrap(), 0, "once per version");
  assert_eq!(ferricheck_server::notify::deliver_due(&state).await.unwrap(), 1);

  let (hook, mut hooks) = receiver(StatusCode::OK).await;
  let channel = s
    .app
    .post(
      &format!("/api/v1/orgs/{}/channels", s.org),
      &s.cookie,
      json!({ "name": "Platform team", "config": { "kind": "webhook", "url": format!("http://127.0.0.1:{}/hook", hook.port()) } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let route = s
    .app
    .post(
      &format!("/api/v1/orgs/{}/alert-routes", s.org),
      &s.cookie,
      json!({ "subject": "infrastructure", "channelId": channel.body["id"] }),
    )
    .await;
  assert_eq!(route.status, StatusCode::CREATED, "{}", route.body);
  assert_eq!(route.body["covers"], "locations, runners and tunnels");

  sqlx::query("UPDATE runners SET last_seen_at = now() - interval '11 minutes'")
    .execute(&state.db)
    .await
    .unwrap();
  assert_eq!(health().await.unwrap(), 1);
  assert_eq!(health().await.unwrap(), 0, "one alert while it stays offline");
  let locations = s.app.get(&format!("/api/v1/orgs/{}/locations", s.org), &s.cookie).await;
  let office = locations.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|l| l["id"] == s.location.as_str())
    .unwrap();
  assert!(office["offlineSince"].is_string(), "{office}");
  assert_eq!(office["runnersOnline"], 0);
  assert_eq!(office["runnersTotal"], 1);

  ferricheck_server::notify::deliver_due(&state).await.unwrap();
  let (_, offline) = hooks.recv().await.unwrap();
  assert_eq!(offline["event"], "location.offline", "{offline}");
  assert_eq!(offline["location"], "Office");
  assert_eq!(offline["dedupKey"], format!("location-{}", s.location));
  assert!(offline.get("incidentId").is_none());

  s.app.post("/runner/v1/claim", &s.runner, claim_as("0.1.0")).await;
  assert_eq!(health().await.unwrap(), 1, "the runner is back");
  ferricheck_server::notify::deliver_due(&state).await.unwrap();
  let (_, recovered) = hooks.recv().await.unwrap();
  assert_eq!(recovered["event"], "location.recovered");
  assert_eq!(recovered["dedupKey"], offline["dedupKey"]);
}

/// A private location's runner on real sockets: its runs carry a
/// traceparent the target sees, keep the runner's name and version, reach
/// the organization's collector as spans, and the runner answers its
/// health and metrics endpoints.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn runs_carry_traces_and_provenance_and_the_runner_reports_health(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  tokio::spawn(app.state.hub.clone().run(pool));
  ferricheck_server::engine::spawn_all(&app.state);
  let plane = serve(app.router.clone()).await;

  let (seen, mut traceparents) = mpsc::unbounded_channel();
  let site = serve(Router::new().route(
    "/health",
    get(move |headers: HeaderMap| {
      let seen = seen.clone();
      async move {
        let traceparent = headers
          .get("traceparent")
          .and_then(|v| v.to_str().ok())
          .map(str::to_owned);
        let _ = seen.send(traceparent);
        StatusCode::OK
      }
    }),
  ))
  .await;
  let (spans, mut exported) = mpsc::unbounded_channel();
  let collector = serve(Router::new().route(
    "/v1/traces",
    post(move |Json(body): Json<Value>| {
      let spans = spans.clone();
      async move {
        let _ = spans.send(body);
        StatusCode::OK
      }
    }),
  ))
  .await;

  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  let (location, runner_key) = app.location_with_key(&cookie, &org).await;
  let settings = app
    .request(
      Method::PUT,
      &format!("/api/v1/orgs/{org}/observability"),
      Some(&cookie),
      Some(json!({
        "tracePropagation": true,
        "traceUrlTemplate": "https://tracing.example.com/trace/{traceId}",
        "otlp": { "endpoint": format!("http://{collector}") },
      })),
    )
    .await;
  assert_eq!(settings.status, StatusCode::OK, "{}", settings.body);

  let listen = {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    probe.local_addr().unwrap()
  };
  let shutdown = CancellationToken::new();
  let runner = tokio::spawn(common::run_runner(
    RunnerConfig {
      url: format!("http://{plane}").parse().unwrap(),
      location_key: Some(runner_key),
      token: None,
      name: Some("runner-1".to_owned()),
      concurrency: 4,
      browsers: 1,
      ferridriver: "ferridriver-not-installed".into(),
      work_dir: Some(common::runner_dir()),
      allow_private_targets: true,
      ca_file: None,
      listen: Some(listen),
      labels: Vec::new(),
      egress_proxy: false,
      sessions: ferricheck_runner::session::SessionConfig::default(),
      sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
    },
    shutdown.clone(),
  ));

  let check = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Health", "kind": "http",
              "config": { "url": format!("http://{site}/health") },
              "intervalSeconds": 3600, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  let id = check.body["id"].as_str().unwrap().to_owned();
  let runs_url = format!("/api/v1/orgs/{org}/projects/web/checks/{id}/runs");
  let first = eventually("the first run", || async {
    let runs = app.get(&runs_url, &cookie).await;
    runs.body["items"].as_array().and_then(|items| items.first().cloned())
  })
  .await;
  assert_eq!(first["status"], "passed", "{first}");
  let run = app
    .get(
      &format!("/api/v1/orgs/{org}/projects/web/runs/{}", first["id"].as_str().unwrap()),
      &cookie,
    )
    .await
    .body;

  let trace_id = run["trace"]["traceId"].as_str().unwrap().to_owned();
  let span_id = run["trace"]["spanId"].as_str().unwrap().to_owned();
  assert_eq!(
    traceparents.recv().await.unwrap().as_deref(),
    Some(format!("00-{trace_id}-{span_id}-01").as_str()),
    "the target saw the run's trace"
  );
  assert_eq!(
    run["trace"]["url"],
    format!("https://tracing.example.com/trace/{trace_id}")
  );
  assert_eq!(run["provenance"]["runnerName"], "runner-1", "{run}");
  assert_eq!(run["provenance"]["runnerVersion"], ferricheck_runner::VERSION);

  let span = tokio::time::timeout(Duration::from_secs(30), exported.recv())
    .await
    .expect("a span reaches the collector")
    .unwrap();
  assert_eq!(
    span["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["traceId"],
    trace_id.as_str()
  );

  let http = reqwest::Client::new();
  let ready = http.get(format!("http://{listen}/readyz")).send().await.unwrap();
  assert_eq!(ready.status(), StatusCode::OK);
  let live = http.get(format!("http://{listen}/healthz")).send().await.unwrap();
  assert_eq!(live.status(), StatusCode::OK);
  let metrics = http
    .get(format!("http://{listen}/metrics"))
    .send()
    .await
    .unwrap()
    .text()
    .await
    .unwrap();
  assert!(metrics.contains("ferricheck_runner_slots 4\n"), "{metrics}");
  assert!(metrics.contains("ferricheck_runner_queued_jobs 0\n"), "{metrics}");
  assert!(metrics.contains("ferricheck_runner_info{version=\""), "{metrics}");

  let locations = app.get(&format!("/api/v1/orgs/{org}/locations"), &cookie).await;
  let office = locations.body["items"]
    .as_array()
    .unwrap()
    .iter()
    .find(|l| l["id"] == location.as_str())
    .unwrap()
    .clone();
  assert_eq!(office["runnersOnline"], 1, "{office}");
  assert_eq!(office["slots"], 4);
  assert_eq!(office["versions"], json!([ferricheck_runner::VERSION]));
  assert_eq!(office["outdatedRunners"], 0);

  shutdown.cancel();
  runner.await.unwrap().unwrap();
}

/// The platform's own conditions alert the operator's organization through
/// its infrastructure routes once they have held long enough, and again
/// when they clear, and `/metrics` says which hold.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn the_platform_alerts_its_operator_when_the_scheduler_falls_behind(pool: PgPool) {
  let app = TestApp::with(pool.clone(), |config| config.operator_org = Some("ops".to_owned()));
  let state = app.state.clone();
  let (cookie, org) = app.signup("salama@example.com", "Ops").await;
  assert_eq!(org, "ops");
  let (hook, mut hooks) = receiver(StatusCode::OK).await;
  let channel = app
    .post(
      &format!("/api/v1/orgs/{org}/channels"),
      &cookie,
      json!({ "name": "Platform team", "config": { "kind": "webhook", "url": format!("http://127.0.0.1:{}/hook", hook.port()) } }),
    )
    .await;
  assert_eq!(channel.status, StatusCode::CREATED, "{}", channel.body);
  let route = app
    .post(
      &format!("/api/v1/orgs/{org}/alert-routes"),
      &cookie,
      json!({ "subject": "infrastructure", "channelId": channel.body["id"] }),
    )
    .await;
  assert_eq!(route.status, StatusCode::CREATED, "{}", route.body);
  let (location, _) = app.location(&cookie, &org).await;
  let check = app
    .post(
      &format!("/api/v1/orgs/{org}/projects/web/checks"),
      &cookie,
      json!({ "name": "Home", "kind": "http", "config": { "url": "https://example.com" },
              "intervalSeconds": 300, "locations": [location] }),
    )
    .await;
  assert_eq!(check.status, StatusCode::CREATED, "{}", check.body);
  ferricheck_server::engine::platform::prepare(&pool).await.unwrap();
  let judge = || async {
    sqlx::query("UPDATE platform_conditions SET checked_at = '-infinity'")
      .execute(&pool)
      .await
      .unwrap();
    ferricheck_server::engine::platform::check(&state).await.unwrap();
  };

  sqlx::query("UPDATE schedules SET next_run_at = now() - interval '5 minutes'")
    .execute(&pool)
    .await
    .unwrap();
  judge().await;
  let held: (
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
  ) = sqlx::query_as("SELECT bad_since, alerted_at FROM platform_conditions WHERE condition = 'scheduler_behind'")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(
    held.0.is_some() && held.1.is_none(),
    "it must hold two minutes first: {held:?}"
  );
  sqlx::query(
    "UPDATE platform_conditions SET bad_since = now() - interval '3 minutes' WHERE condition = 'scheduler_behind'",
  )
  .execute(&pool)
  .await
  .unwrap();
  judge().await;
  let metrics = ferricheck_server::engine::platform::render(&state).await.unwrap();
  assert!(
    metrics.contains("ferricheck_platform_condition{condition=\"scheduler_behind\"} 1"),
    "{metrics}"
  );
  assert!(metrics.contains("ferricheck_platform_condition{condition=\"queue_growing\"} 0"));
  ferricheck_server::notify::deliver_due(&state).await.unwrap();
  let (_, degraded) = hooks.recv().await.unwrap();
  assert_eq!(degraded["event"], "platform.degraded", "{degraded}");
  assert!(
    degraded["title"].as_str().unwrap().starts_with("The scheduler is 3"),
    "{degraded}"
  );
  assert_eq!(degraded["dedupKey"], "platform:scheduler_behind");
  judge().await;
  ferricheck_server::notify::deliver_due(&state).await.unwrap();
  assert!(hooks.try_recv().is_err(), "one alert while it holds");

  sqlx::query("UPDATE schedules SET next_run_at = now() + interval '1 hour'")
    .execute(&pool)
    .await
    .unwrap();
  judge().await;
  ferricheck_server::notify::deliver_due(&state).await.unwrap();
  let (_, recovered) = hooks.recv().await.unwrap();
  assert_eq!(recovered["event"], "platform.recovered", "{recovered}");
  assert_eq!(recovered["title"], "The scheduler is back to normal.");
  assert_eq!(recovered["dedupKey"], degraded["dedupKey"]);
}

/// `/metrics` names every pool and the platform's state, so it is never
/// served unguarded on the API's address: only behind its token, or on an
/// address of its own.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn metrics_are_served_only_behind_a_token_or_on_their_own_address(pool: PgPool) {
  let handle = metrics_exporter_prometheus::PrometheusBuilder::new()
    .build_recorder()
    .handle();
  let http = reqwest::Client::new();
  let status = |address: SocketAddr, token: Option<&'static str>| {
    let http = http.clone();
    async move {
      let mut request = http.get(format!("http://{address}/metrics"));
      if let Some(token) = token {
        request = request.bearer_auth(token);
      }
      let response = request.send().await.unwrap();
      (response.status(), response.text().await.unwrap())
    }
  };

  let open = TestApp::new(pool.clone());
  let unguarded = serve(ferricheck_server::api::router(open.state.clone(), Some(handle.clone()))).await;
  assert_eq!(
    status(unguarded, None).await.0,
    StatusCode::NOT_FOUND,
    "nothing says who may read it"
  );

  let guarded = TestApp::with(pool.clone(), |config| config.metrics_token = Some("s3cret".to_owned()));
  let api = serve(ferricheck_server::api::router(
    guarded.state.clone(),
    Some(handle.clone()),
  ))
  .await;
  assert_eq!(status(api, None).await.0, StatusCode::UNAUTHORIZED);
  assert_eq!(status(api, Some("guess")).await.0, StatusCode::UNAUTHORIZED);
  let (ok, text) = status(api, Some("s3cret")).await;
  assert_eq!(ok, StatusCode::OK);
  assert!(text.contains("ferricheck_scheduler_lag_seconds"), "{text}");

  let apart = TestApp::with(pool, |config| {
    config.metrics_bind = Some("127.0.0.1:0".parse().unwrap());
  });
  let api = serve(ferricheck_server::api::router(
    apart.state.clone(),
    Some(handle.clone()),
  ))
  .await;
  assert_eq!(
    status(api, None).await.0,
    StatusCode::NOT_FOUND,
    "the API's address serves none"
  );
  let own = serve(ferricheck_server::api::health::metrics_router(handle, None).with_state(apart.state.clone())).await;
  let (ok, text) = status(own, None).await;
  assert_eq!(ok, StatusCode::OK);
  assert!(text.contains("ferricheck_platform_condition"), "{text}");
}

/// Every API response refuses sniffing and framing by other origins, and
/// behind HTTPS tells browsers to keep to it.
#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn responses_carry_the_security_headers(pool: PgPool) {
  let plain = TestApp::new(pool.clone());
  let response = plain.request(Method::GET, "/healthz", None, None).await;
  assert_eq!(response.headers["x-content-type-options"], "nosniff");
  assert_eq!(response.headers["x-frame-options"], "SAMEORIGIN");
  assert_eq!(response.headers["referrer-policy"], "strict-origin-when-cross-origin");
  assert!(
    response.headers.get("strict-transport-security").is_none(),
    "not over plain HTTP"
  );
  let secure = TestApp::with(pool, |config| {
    config.public_url = "https://ferricheck.example.com".parse().unwrap();
  });
  let response = secure.request(Method::GET, "/healthz", None, None).await;
  assert_eq!(response.headers["strict-transport-security"], "max-age=31536000");
}

#[tokio::test]
async fn a_test_runner_takes_its_work_directory_with_it() {
  let dir = common::runner_dir();
  let shutdown = CancellationToken::new();
  let runner = tokio::spawn(common::run_runner(
    RunnerConfig {
      url: "http://127.0.0.1:9".parse().unwrap(),
      location_key: Some("fcl_nobody".to_owned()),
      token: None,
      name: Some("runner-1".to_owned()),
      concurrency: 1,
      browsers: 0,
      ferridriver: "ferridriver".into(),
      work_dir: Some(dir.clone()),
      allow_private_targets: true,
      ca_file: None,
      listen: None,
      labels: Vec::new(),
      egress_proxy: false,
      sessions: ferricheck_runner::session::SessionConfig::default(),
      sandbox: ferricheck_runner::sandbox::SandboxConfig::default(),
    },
    shutdown.clone(),
  ));
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(dir.exists());
  shutdown.cancel();
  let _ = runner.await;
  assert!(!dir.exists(), "{} was left behind", dir.display());
}
