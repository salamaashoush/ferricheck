use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
  #[error("{0}")]
  BadRequest(String),
  #[error("authentication required")]
  Unauthenticated,
  #[error("{0}")]
  Forbidden(&'static str),
  #[error("{0} not found")]
  NotFound(&'static str),
  #[error("{0}")]
  Conflict(String),
  #[error("{0}")]
  Unprocessable(String),
  /// Unprocessable, and caused by one input field.
  #[error("{message}")]
  Invalid { field: String, message: String },
  #[error("{0}")]
  Gone(String),
  #[error("{0}")]
  TooMany(&'static str),
  #[error("{0}")]
  Unavailable(String),
  #[error(transparent)]
  Internal(#[from] anyhow::Error),
}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Serialize, utoipa::ToSchema)]
pub struct ErrorBody {
  pub error: ErrorDetail,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ErrorDetail {
  /// Stable machine-readable code.
  pub code: &'static str,
  pub message: String,
  /// The input field at fault, as a dotted path (`config.assertions.2`).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub field: Option<String>,
}

impl ApiError {
  pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
    Self::Invalid {
      field: field.into(),
      message: message.into(),
    }
  }

  const fn parts(&self) -> (StatusCode, &'static str) {
    match self {
      Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
      Self::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
      Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
      Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
      Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
      Self::Unprocessable(_) | Self::Invalid { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
      Self::Gone(_) => (StatusCode::GONE, "gone"),
      Self::TooMany(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
      Self::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
      Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
  }
}

impl IntoResponse for ApiError {
  fn into_response(self) -> Response {
    let (status, code) = self.parts();
    let field = match &self {
      Self::Invalid { field, .. } => Some(field.clone()),
      _ => None,
    };
    let message = match &self {
      Self::Internal(error) => {
        tracing::error!(error = ?error, "request failed");
        "internal error".to_owned()
      },
      other => other.to_string(),
    };
    (
      status,
      Json(ErrorBody {
        error: ErrorDetail { code, message, field },
      }),
    )
      .into_response()
  }
}

impl From<sqlx::Error> for ApiError {
  fn from(error: sqlx::Error) -> Self {
    if let sqlx::Error::Database(db) = &error {
      if db.is_unique_violation() {
        return Self::Conflict(conflict_message(db.constraint()));
      }
      if db.is_foreign_key_violation() {
        return Self::BadRequest("a referenced record does not exist".to_owned());
      }
      if db.is_check_violation() {
        return Self::Unprocessable(format!("invalid value ({})", db.constraint().unwrap_or("check")));
      }
    }
    Self::Internal(error.into())
  }
}

fn conflict_message(constraint: Option<&str>) -> String {
  match constraint {
    Some("users_email_key") => "an account with that email already exists".to_owned(),
    Some("organizations_slug_key") => "that organization slug is taken".to_owned(),
    Some("projects_org_id_slug_key") => "a project with that slug already exists".to_owned(),
    Some("status_pages_slug_key") => "that status page slug is taken".to_owned(),
    Some("status_pages_custom_domain_key") => "another status page already uses that domain".to_owned(),
    Some("secrets_name") => "a secret with that name already exists".to_owned(),
    Some("locations_slug") => "a location with that slug already exists".to_owned(),
    Some(other) => format!("already exists ({other})"),
    None => "already exists".to_owned(),
  }
}

impl From<ferricheck_core::ConfigError> for ApiError {
  fn from(error: ferricheck_core::ConfigError) -> Self {
    match error.field() {
      Some(field) => Self::invalid(field, error.to_string()),
      None => Self::Unprocessable(error.to_string()),
    }
  }
}

impl From<ferricheck_core::model::UnknownVariant> for ApiError {
  fn from(error: ferricheck_core::model::UnknownVariant) -> Self {
    Self::Internal(error.into())
  }
}
