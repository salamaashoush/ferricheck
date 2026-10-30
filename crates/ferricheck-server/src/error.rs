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
  /// A credential presented for exchange that was refused, with why.
  #[error("{0}")]
  InvalidToken(String),
  /// Authenticated, and refused by a policy that says why in its own words.
  #[error("{0}")]
  Denied(String),
  #[error("this API key lacks the `{0}` scope")]
  MissingScope(crate::scopes::Scope),
  #[error("this organization requires two-factor authentication; turn it on in your account's security settings")]
  MfaRequired,
  #[error("your organization signs you in through its identity provider; continue with SSO")]
  SsoRequired,
  #[error("{0} not found")]
  NotFound(&'static str),
  #[error("{0}")]
  Conflict(String),
  /// Work asked for at a paused location.
  #[error("{0}")]
  LocationPaused(String),
  #[error("{0}")]
  Unprocessable(String),
  /// Unprocessable, and caused by one input field.
  #[error("{message}")]
  Invalid { field: String, message: String },
  #[error("{0}")]
  Gone(String),
  /// A runner older than the control plane accepts.
  #[error("{0}")]
  UpgradeRequired(String),
  #[error("{0}")]
  TooLarge(String),
  #[error("{0}")]
  TooMany(&'static str),
  /// Over a rate limit; retry after this many seconds.
  #[error("rate limit exceeded, retry in {0} s")]
  RateLimited(u64),
  /// Refused rather than queued: a quota is reached or nothing can serve
  /// the request now; retry after `retry_after` seconds.
  #[error("{message}")]
  Busy {
    code: &'static str,
    message: String,
    retry_after: u64,
  },
  #[error("{0}")]
  Unavailable(String),
  /// A destructive or wide change made with an API key: nothing was done,
  /// and the same request with the token goes ahead.
  #[error("{message}")]
  ConfirmationRequired {
    message: String,
    confirmation: Box<Confirmation>,
  },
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
  /// `confirmation_required`: what the change would do, and the token that
  /// lets the same request go ahead.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub confirmation: Option<Box<Confirmation>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
  /// Sent back as the request's `confirmation` field.
  pub token: String,
  pub expires_at: chrono::DateTime<chrono::Utc>,
  /// What the request would change, in the shape of its normal result.
  #[schema(value_type = Object)]
  pub plan: serde_json::Value,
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
      Self::Forbidden(_) | Self::Denied(_) => (StatusCode::FORBIDDEN, "forbidden"),
      Self::InvalidToken(_) => (StatusCode::UNAUTHORIZED, "invalid_token"),
      Self::MissingScope(_) => (StatusCode::FORBIDDEN, "insufficient_scope"),
      Self::MfaRequired => (StatusCode::FORBIDDEN, "mfa_required"),
      Self::SsoRequired => (StatusCode::FORBIDDEN, "sso_required"),
      Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
      Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
      Self::LocationPaused(_) => (StatusCode::CONFLICT, "location_paused"),
      Self::Unprocessable(_) | Self::Invalid { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
      Self::Gone(_) => (StatusCode::GONE, "gone"),
      Self::UpgradeRequired(_) => (StatusCode::UPGRADE_REQUIRED, "upgrade_required"),
      Self::TooLarge(_) => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
      Self::TooMany(_) | Self::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
      Self::Busy { code, .. } => (StatusCode::TOO_MANY_REQUESTS, code),
      Self::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
      Self::ConfirmationRequired { .. } => (StatusCode::PRECONDITION_REQUIRED, "confirmation_required"),
      Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
  }
}

impl IntoResponse for ApiError {
  fn into_response(self) -> Response {
    let (status, code) = self.parts();
    let message = match &self {
      Self::Internal(error) => {
        tracing::error!(error = ?error, "request failed");
        "internal error".to_owned()
      },
      other => other.to_string(),
    };
    let retry_after = match &self {
      Self::RateLimited(seconds)
      | Self::Busy {
        retry_after: seconds, ..
      } => Some(*seconds),
      _ => None,
    };
    let (field, confirmation) = match self {
      Self::Invalid { field, .. } => (Some(field), None),
      Self::ConfirmationRequired { confirmation, .. } => (None, Some(confirmation)),
      _ => (None, None),
    };
    let mut response = (
      status,
      Json(ErrorBody {
        error: ErrorDetail {
          code,
          message,
          field,
          confirmation,
        },
      }),
    )
      .into_response();
    if let Some(seconds) = retry_after {
      response
        .headers_mut()
        .insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from(seconds));
    }
    response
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
    Some("variables_name") => "a variable with that name already exists".to_owned(),
    Some("environments_project_id_name_key") => "the project already has an environment with that name".to_owned(),
    Some("checks_key") => "another check in that project and environment has that deploy key".to_owned(),
    Some("locations_slug") => "a location with that slug already exists".to_owned(),
    Some("browser_files_project_id_kind_name_key") => {
      "the project already has a file of that kind with that name".to_owned()
    },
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
