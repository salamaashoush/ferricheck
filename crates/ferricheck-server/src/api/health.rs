use std::sync::LazyLock;

use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use metrics_exporter_prometheus::{BuildError, Matcher, PrometheusBuilder, PrometheusHandle};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;

use crate::config::ServerConfig;
use crate::state::AppState;

/// The buckets of every latency histogram, in seconds: from a cached read
/// to a long poll, a slow webhook and a delivery retried for minutes.
const LATENCY_BUCKETS: &[f64] = &[
  0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 300.0, 900.0, 3600.0,
];

/// The recorder `/metrics` renders, with every `_seconds` histogram in
/// `LATENCY_BUCKETS`.
pub fn recorder() -> Result<PrometheusBuilder, BuildError> {
  PrometheusBuilder::new().set_buckets_for_metric(Matcher::Suffix("_seconds".to_owned()), LATENCY_BUCKETS)
}

/// Times each request by the route it matched, never its raw path, so a
/// series stands for a route and the count of series stays bounded. A
/// streamed response counts until its headers.
pub async fn observe(request: Request, next: Next) -> Response {
  let route = request
    .extensions()
    .get::<MatchedPath>()
    .map_or_else(|| "unmatched".to_owned(), |path| path.as_str().to_owned());
  let method = request.method().as_str().to_owned();
  let started = Instant::now();
  let response = next.run(request).await;
  let status = match response.status().as_u16() / 100 {
    1 => "1xx",
    2 => "2xx",
    3 => "3xx",
    4 => "4xx",
    _ => "5xx",
  };
  metrics::histogram!("ferricheck_http_request_duration_seconds",
    "method" => method, "route" => route, "status" => status)
  .record(started.elapsed().as_secs_f64());
  response
}

/// How long a request would wait for a connection from each pool, asked
/// once a second, since the pool says nothing about the waits it serves.
pub async fn probe_pools(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(1));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    probe_once(&state).await;
  }
}

pub async fn probe_once(state: &AppState) {
  for (name, pool) in state.pools() {
    let started = Instant::now();
    if let Ok(connection) = pool.acquire().await {
      metrics::histogram!("ferricheck_database_pool_wait_seconds", "pool" => name)
        .record(started.elapsed().as_secs_f64());
      drop(connection);
    }
  }
}

/// Liveness and readiness, and `/metrics` when a token guards it on this
/// address. `/metrics` is never served unguarded on the API's address: it
/// names every pool and the platform's state.
pub fn router(config: &ServerConfig, metrics: Option<PrometheusHandle>) -> Router<AppState> {
  let router = Router::new()
    .route("/healthz", get(|| async { "ok" }))
    .route("/readyz", get(ready));
  match (metrics, &config.metrics_token, config.metrics_bind) {
    (Some(handle), Some(token), None) => router.merge(metrics_router(handle, Some(token.clone()))),
    _ => router,
  }
}

/// `/metrics`, asking for `token` when there is one: on the API's address,
/// or on `FERRICHECK_METRICS_BIND`.
pub fn metrics_router(handle: PrometheusHandle, token: Option<String>) -> Router<AppState> {
  Router::new().route(
    "/metrics",
    get(move |State(state): State<AppState>, headers: HeaderMap| {
      let (handle, token) = (handle.clone(), token.clone());
      async move {
        if let Some(token) = token {
          let given = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or_default();
          if !crate::crypto::constant_time_eq(given.trim().as_bytes(), token.as_bytes()) {
            return (
              StatusCode::UNAUTHORIZED,
              [(header::WWW_AUTHENTICATE, "Bearer")],
              "send FERRICHECK_METRICS_TOKEN as a bearer token".to_owned(),
            )
              .into_response();
          }
        }
        render(&state, &handle).await.into_response()
      }
    }),
  )
}

async fn render(state: &AppState, handle: &PrometheusHandle) -> String {
  if let Err(error) = export_queue(state).await {
    tracing::warn!(%error, "reading the queue for metrics failed");
  }
  let mut text = handle.render();
  match crate::api::signals::signals(&state.db, None).await {
    Ok(signals) => text.push_str(&crate::api::signals::render(&signals)),
    Err(error) => tracing::warn!(%error, "reading the pools' signals for metrics failed"),
  }
  match crate::engine::platform::render(state).await {
    Ok(platform) => text.push_str(&platform),
    Err(error) => tracing::warn!(%error, "reading the platform's health for metrics failed"),
  }
  text
}

/// Ready when not shutting down and the database answers.
async fn ready(State(state): State<AppState>) -> (StatusCode, &'static str) {
  if state.shutdown.is_cancelled() {
    return (StatusCode::SERVICE_UNAVAILABLE, "shutting down");
  }
  match crate::engine::encryption::ready(&state.db, &state.crypto).await {
    Ok(true) => (StatusCode::OK, "ready"),
    Ok(false) => (
      StatusCode::SERVICE_UNAVAILABLE,
      "a data key is wrapped under an operator key this replica lacks; add it to FERRICHECK_SECRET_KEYS_PREVIOUS",
    ),
    Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "database unavailable"),
  }
}

type Series = [(&'static str, String); 7];

/// The series exported last time, so one whose queue emptied reads zero
/// rather than its last value.
static EXPORTED: LazyLock<Mutex<FxHashSet<Series>>> = LazyLock::new(Mutex::default);

/// `ferricheck_queue_depth`: due jobs waiting per location and requirement,
/// read from the database at each scrape, so every replica reports the
/// same numbers and an autoscaler can read any of them.
async fn export_queue(state: &AppState) -> sqlx::Result<()> {
  let rows = crate::api::locations::queue_depth(&state.db, None, None).await?;
  let mut now = FxHashSet::default();
  for row in rows {
    let browser = row.browser_label();
    let series: Series = [
      ("location", row.location_id.to_string()),
      ("kind", row.kind),
      ("resource", row.resource),
      ("browser", browser),
      ("labels", row.labels.join(",")),
      ("isolation", row.isolation),
      ("priority", row.priority.to_string()),
    ];
    metrics::gauge!("ferricheck_queue_depth", &series).set(f64::from(u32::try_from(row.queued).unwrap_or(u32::MAX)));
    now.insert(series);
  }
  let mut exported = EXPORTED.lock();
  for gone in exported.difference(&now) {
    metrics::gauge!("ferricheck_queue_depth", gone).set(0.0);
  }
  *exported = now;
  Ok(())
}
