use std::sync::LazyLock;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse as _;
use axum::routing::get;
use metrics_exporter_prometheus::PrometheusHandle;
use parking_lot::Mutex;
use rustc_hash::FxHashSet;

use crate::config::ServerConfig;
use crate::state::AppState;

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

/// Ready when the database answers.
async fn ready(State(state): State<AppState>) -> (StatusCode, &'static str) {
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
