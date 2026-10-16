use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use metrics_exporter_prometheus::PrometheusHandle;

use crate::state::AppState;

pub fn router(metrics: Option<PrometheusHandle>) -> Router<AppState> {
  let router = Router::new()
    .route("/healthz", get(|| async { "ok" }))
    .route("/readyz", get(ready));
  match metrics {
    Some(handle) => router.route("/metrics", get(move || std::future::ready(handle.render()))),
    None => router,
  }
}

/// Ready when the database answers.
async fn ready(State(state): State<AppState>) -> (StatusCode, &'static str) {
  match sqlx::query("SELECT 1").execute(&state.db).await {
    Ok(_) => (StatusCode::OK, "ready"),
    Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "database unavailable"),
  }
}
