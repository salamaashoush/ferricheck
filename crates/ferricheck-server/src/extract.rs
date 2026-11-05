//! The extractors handlers take for a request's path, query and JSON body.
//! axum's own refuse a malformed id or body in plain text, outside the
//! error envelope the web app, the CLI and agents read; these refuse with
//! an `ApiError`. A path segment that does not parse names nothing, so it
//! is not found rather than a bad request.

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{FromRequest, FromRequestParts, OptionalFromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::QueryRejection;
use serde::Serialize;

use crate::error::ApiError;

#[derive(Debug, Clone, Copy, Default, FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub struct Path<T>(pub T);

#[derive(Debug, Clone, Copy, Default, FromRequestParts)]
#[from_request(via(axum_extra::extract::Query), rejection(ApiError))]
pub struct Query<T>(pub T);

#[derive(Debug, Clone, Copy, Default, FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct Json<T>(pub T);

/// No body at all is `None`; a body that is not the JSON asked for is
/// refused as `Json` refuses it.
impl<T, S> OptionalFromRequest<S> for Json<T>
where
  T: serde::de::DeserializeOwned,
  S: Send + Sync,
{
  type Rejection = ApiError;

  async fn from_request(request: Request, state: &S) -> Result<Option<Self>, Self::Rejection> {
    let body = <axum::Json<T> as OptionalFromRequest<S>>::from_request(request, state).await?;
    Ok(body.map(|axum::Json(body)| Self(body)))
  }
}

impl<T: Serialize> IntoResponse for Json<T> {
  fn into_response(self) -> Response {
    axum::Json(self.0).into_response()
  }
}

impl From<PathRejection> for ApiError {
  fn from(rejection: PathRejection) -> Self {
    use axum::extract::path::ErrorKind;
    if let PathRejection::FailedToDeserializePathParams(error) = &rejection {
      match error.kind() {
        ErrorKind::ParseError { value, .. }
        | ErrorKind::ParseErrorAtKey { value, .. }
        | ErrorKind::ParseErrorAtIndex { value, .. }
        | ErrorKind::DeserializeError { value, .. } => {
          return Self::NothingAt(format!("nothing is at this path: `{value}` is not an id"));
        },
        // A type's own parser refusing the segment, as an id's does.
        ErrorKind::Message(_) | ErrorKind::InvalidUtf8InPathParam { .. } => {
          return Self::NothingAt("nothing is at this path".to_owned());
        },
        _ => {},
      }
    }
    Self::Internal(anyhow::anyhow!("{}", rejection.body_text()))
  }
}

impl From<QueryRejection> for ApiError {
  fn from(rejection: QueryRejection) -> Self {
    Self::BadRequest(rejection.body_text())
  }
}

impl From<JsonRejection> for ApiError {
  fn from(rejection: JsonRejection) -> Self {
    let message = rejection.body_text();
    match rejection.status() {
      StatusCode::UNPROCESSABLE_ENTITY => Self::Unprocessable(message),
      StatusCode::UNSUPPORTED_MEDIA_TYPE => {
        Self::UnsupportedMediaType("send the body as JSON, with `Content-Type: application/json`".to_owned())
      },
      StatusCode::PAYLOAD_TOO_LARGE => Self::TooLarge(message),
      _ => Self::BadRequest(message),
    }
  }
}

#[cfg(test)]
mod tests {
  use axum::Router;
  use axum::body::Body;
  use axum::http::Request;
  use axum::routing::{get, post};
  use tower::ServiceExt as _;
  use uuid::Uuid;

  use super::*;

  async fn answer(router: Router, request: Request<Body>) -> (StatusCode, serde_json::Value) {
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&body).expect("an error envelope"))
  }

  #[derive(serde::Deserialize, Serialize)]
  struct Thing {
    kind: String,
  }

  #[derive(serde::Deserialize)]
  struct Filter {
    limit: u32,
  }

  fn router() -> Router {
    Router::new()
      .route(
        "/things/{id}",
        get(|Path(id): Path<Uuid>| async move { id.to_string() }),
      )
      .route(
        "/things",
        get(|Query(filter): Query<Filter>| async move { filter.limit.to_string() }),
      )
      .route("/things", post(|Json(thing): Json<Thing>| async move { Json(thing) }))
  }

  #[tokio::test]
  async fn refusals_carry_the_error_envelope() {
    let (status, body) = answer(
      router(),
      Request::get("/things/not-a-uuid").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(
      body["error"]["message"],
      "nothing is at this path: `not-a-uuid` is not an id"
    );

    let (status, body) = answer(
      router(),
      Request::get("/things?limit=many").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");

    let json = |body: &'static str| {
      Request::post("/things")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
    };
    let (status, body) = answer(router(), json("{bad")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
    let (status, body) = answer(router(), json(r#"{"kind":1}"#)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "invalid");
    assert!(body["error"]["message"].as_str().unwrap().contains("kind"), "{body}");

    let (status, body) = answer(router(), Request::post("/things").body(Body::from("{}")).unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(body["error"]["code"], "unsupported_media_type");
  }

  #[tokio::test]
  async fn a_json_answer_is_still_json() {
    let response = router()
      .oneshot(
        Request::post("/things")
          .header("content-type", "application/json")
          .body(Body::from(r#"{"kind":"a"}"#))
          .unwrap(),
      )
      .await
      .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/json");
  }
}
