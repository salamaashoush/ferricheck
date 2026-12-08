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
  #[error("these credentials lack the {0} scope")]
  MissingScope(crate::scopes::Scope),
  #[error("this organization requires two-factor authentication; turn it on in your account's security settings")]
  MfaRequired,
  #[error("your organization signs you in through its identity provider; continue with SSO")]
  SsoRequired,
  #[error("{0} not found")]
  NotFound(&'static str),
  /// A path that names nothing, saying why.
  #[error("{0}")]
  NothingAt(String),
  #[error("{0}")]
  Conflict(String),
  /// Conflict, over a value one input field holds: another record has it.
  #[error("{message}")]
  ConflictOn { field: String, message: String },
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
  UnsupportedMediaType(String),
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
  /// Refused until the organization's plan or spend limit allows it: an
  /// allowance is used up or a limit is reached.
  #[error("{message}")]
  PaymentRequired { code: &'static str, message: String },
  #[error("{0}")]
  Unavailable(String),
  /// A feature this server was not set up for, such as AI without a model
  /// configured: retrying changes nothing until its operator sets it up.
  #[error("{0}")]
  NotConfigured(String),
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
  /// `insufficient_scope`: the scope the credentials lack.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub scope: Option<crate::scopes::Scope>,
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

  pub fn conflict_on(field: impl Into<String>, message: impl Into<String>) -> Self {
    Self::ConflictOn {
      field: field.into(),
      message: message.into(),
    }
  }

  /// Refuses an action because the organization has reached a plan quota.
  pub fn plan_limit(message: impl Into<String>) -> Self {
    Self::PaymentRequired {
      code: "plan_limit",
      message: message.into(),
    }
  }

  /// Names a refused field inside the object the request sent it in
  /// (`project.slug`), for a request holding two objects' fields.
  #[must_use]
  pub fn within(self, object: &str) -> Self {
    match self {
      Self::Invalid { field, message } => Self::Invalid {
        field: format!("{object}.{field}"),
        message,
      },
      Self::ConflictOn { field, message } => Self::ConflictOn {
        field: format!("{object}.{field}"),
        message,
      },
      other => other,
    }
  }

  /// Moves a conflict over `field` onto `source`, with `message`, for a
  /// request that derived `field` from `source` rather than sending it.
  #[must_use]
  pub fn derived(self, field: &str, source: &str, message: impl FnOnce() -> String) -> Self {
    match self {
      Self::ConflictOn { field: taken, .. } if taken == field => Self::conflict_on(source, message()),
      other => other,
    }
  }

  const fn parts(&self) -> (StatusCode, &'static str) {
    match self {
      Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
      Self::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
      Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
      Self::Denied(_) => (StatusCode::FORBIDDEN, "denied"),
      Self::InvalidToken(_) => (StatusCode::UNAUTHORIZED, "invalid_token"),
      Self::MissingScope(_) => (StatusCode::FORBIDDEN, "insufficient_scope"),
      Self::MfaRequired => (StatusCode::FORBIDDEN, "mfa_required"),
      Self::SsoRequired => (StatusCode::FORBIDDEN, "sso_required"),
      Self::NotFound(_) | Self::NothingAt(_) => (StatusCode::NOT_FOUND, "not_found"),
      Self::Conflict(_) | Self::ConflictOn { .. } => (StatusCode::CONFLICT, "conflict"),
      Self::LocationPaused(_) => (StatusCode::CONFLICT, "location_paused"),
      Self::Unprocessable(_) | Self::Invalid { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
      Self::Gone(_) => (StatusCode::GONE, "gone"),
      Self::UpgradeRequired(_) => (StatusCode::UPGRADE_REQUIRED, "upgrade_required"),
      Self::TooLarge(_) => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
      Self::UnsupportedMediaType(_) => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type"),
      Self::TooMany(_) | Self::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
      Self::Busy { code, .. } => (StatusCode::TOO_MANY_REQUESTS, code),
      Self::PaymentRequired { code, .. } => (StatusCode::PAYMENT_REQUIRED, code),
      Self::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
      Self::NotConfigured(_) => (StatusCode::NOT_IMPLEMENTED, "not_configured"),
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
    let scope = match &self {
      Self::MissingScope(scope) => Some(*scope),
      _ => None,
    };
    let (field, confirmation) = match self {
      Self::Invalid { field, .. } | Self::ConflictOn { field, .. } => (Some(field), None),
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
          scope,
        },
      }),
    )
      .into_response();
    if let Some(seconds) = retry_after {
      response
        .headers_mut()
        .insert(http::header::RETRY_AFTER, http::HeaderValue::from(seconds));
    }
    response
  }
}

impl From<sqlx::Error> for ApiError {
  fn from(error: sqlx::Error) -> Self {
    if let sqlx::Error::Database(db) = &error {
      if db.is_unique_violation() {
        return match taken(db.constraint()) {
          (Some(field), message) => Self::conflict_on(field, message),
          (None, message) => Self::Conflict(message),
        };
      }
      if db.is_foreign_key_violation() {
        return Self::BadRequest("a referenced record does not exist".to_owned());
      }
      if db.is_check_violation() {
        return Self::Unprocessable(format!("invalid value ({})", db.constraint().unwrap_or("check")));
      }
      // untranslatable_character, character_not_in_repertoire: a NUL in
      // text or in a JSON string, which Postgres cannot store.
      if matches!(db.code().as_deref(), Some("22P05" | "22021")) {
        return Self::Unprocessable("text cannot contain the NUL character (\\u0000)".to_owned());
      }
    }
    Self::Internal(error.into())
  }
}

/// The input field a unique constraint guards, named as requests send it,
/// and what to say when another record already holds the value. A handler
/// that derives the value from another field moves the conflict there
/// with `ApiError::derived`.
fn taken(constraint: Option<&str>) -> (Option<&'static str>, String) {
  let (field, message) = match constraint {
    Some("users_email_key") => (Some("email"), "an account with that email already exists"),
    Some("organizations_slug_key") => (Some("slug"), "that organization slug is taken"),
    Some("projects_org_id_slug_key") => (Some("slug"), "a project with that slug already exists"),
    Some("status_pages_slug_key") => (Some("slug"), "that status page address is taken"),
    Some("status_pages_custom_domain_key") => (Some("customDomain"), "another status page already uses that domain"),
    Some("maintenance_announcements_window_id_page_id_key") => (
      Some("windowId"),
      "that maintenance window is already announced on this page",
    ),
    Some("variables_name") => (Some("name"), "this scope already has a variable named that"),
    Some("environments_project_id_name_key") => (Some("name"), "the project already has an environment with that name"),
    Some("checks_key") => (
      Some("key"),
      "another check in that project and environment has that deploy key",
    ),
    Some("locations_slug") => (Some("slug"), "a location with that slug already exists"),
    Some("browser_files_project_id_kind_name_key") => (
      Some("name"),
      "the project already has a file of that kind with that name",
    ),
    Some("saved_views_name") => (Some("name"), "you already have a view of this list with that name"),
    Some("browser_profiles_project_id_name_key") => (Some("name"), "the project already has a profile with that name"),
    Some("org_domains_org_id_domain_key") => (Some("domain"), "that domain is already listed"),
    Some("org_domains_verified") => (None, "another organization has already verified this domain"),
    Some("group_roles_unique") => (Some("groupName"), "that group already has a role there"),
    Some("trust_policies_project_id_name_key") => {
      (Some("name"), "the project already has a trust policy with that name")
    },
    Some("alert_channels_name") => (Some("name"), "another channel already has that name"),
    Some("escalation_policies_name") => (Some("name"), "another escalation policy already has that name"),
    Some("schedules_name") => (Some("name"), "another schedule already has that name"),
    Some("tunnels_name") => (Some("name"), "the project already has an open tunnel with that name"),
    Some("org_roles_name") => (Some("name"), "another role already has that name"),
    Some("audit_destinations_name") => (Some("name"), "another audit destination already has that name"),
    Some("passkeys_credential") => (None, "that passkey is already registered"),
    Some(other) => return (None, format!("already exists ({other})")),
    None => (None, "already exists"),
  };
  (field, message.to_owned())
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
