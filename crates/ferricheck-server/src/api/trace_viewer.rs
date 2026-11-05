//! The Playwright trace viewer, served from the control plane's own origin
//! so the run page can embed it and it can read a run's trace with the
//! viewer's session cookie. The app's paths and service-worker scope are
//! baked under `/trace`.

use axum::Router;
use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ferridriver_viewer::apps::{self, App};

use crate::extract::Path;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
  Router::new()
    .route("/trace/", get(index))
    .route("/trace/{*path}", get(asset))
}

async fn index() -> Response {
  asset_response("index.html")
}

async fn asset(Path(path): Path<String>) -> Response {
  asset_response(&path)
}

fn asset_response(path: &str) -> Response {
  let Some(bytes) = App::TraceViewer.asset(path) else {
    return StatusCode::NOT_FOUND.into_response();
  };
  Response::builder()
    .header(header::CONTENT_TYPE, apps::content_type(path))
    .header(header::CACHE_CONTROL, apps::cache_control(path))
    .header("x-content-type-options", "nosniff")
    .body(Body::from(bytes))
    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
