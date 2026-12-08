//! Public deployment metadata and capability flags (`GET /api/v1/meta`).
//!
//! Lets the web app and CLI adapt cleanly to self-hosted vs cloud deployments
//! without guessing from 404s or probing billing routes.

use axum::extract::State;
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::config::Signup;
use crate::error::ApiResult;
use crate::extract::Json;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(get_meta))
}

#[expect(
  clippy::struct_excessive_bools,
  reason = "public JSON API payload exposing independent instance capability flags"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetaResponse {
  /// Server version (`CARGO_PKG_VERSION`).
  pub version: String,
  /// Commit SHA this build was produced from (`FERRICHECK_BUILD_SHA`), if set.
  pub build_sha: Option<String>,
  /// `"cloud"` when built with the `cloud` feature and plans are enabled,
  /// otherwise `"self_hosted"`.
  pub edition: &'static str,
  /// Whether Stripe billing is configured on this server.
  pub billing: bool,
  /// Whether commercial plan limits are enforced.
  pub plans: bool,
  /// Account signup mode: `"open"` or `"invite"`.
  pub signup: &'static str,
  /// True when zero users exist in the database and initial setup is needed.
  pub needs_setup: bool,
  /// Whether outbound SMTP email is configured.
  pub email: bool,
  /// Whether a server-wide AI provider is configured.
  pub ai: bool,
  /// Whether a server-wide AI provider is configured (explicit capability flag).
  pub ai_configured: bool,
  /// Whether Twilio SMS/voice paging is configured.
  pub phone_paging: bool,
}

impl MetaResponse {
  #[must_use]
  pub fn from_state(state: &AppState, needs_setup: bool) -> Self {
    let plans = state.config.plans_active();
    let billing = cfg!(feature = "cloud") && state.billing.configured();
    let edition = if cfg!(feature = "cloud") && (plans || billing) {
      "cloud"
    } else {
      "self_hosted"
    };
    let signup = match state.config.signup {
      Signup::Open => "open",
      Signup::Invite => "invite",
    };
    let build_sha = state
      .config
      .build_sha
      .as_deref()
      .map(str::trim)
      .filter(|sha| !sha.is_empty())
      .map(str::to_owned);
    let ai_configured = state.ai.has_server_key();
    Self {
      version: env!("CARGO_PKG_VERSION").to_owned(),
      build_sha,
      edition,
      billing,
      plans,
      signup,
      needs_setup,
      email: state.mailer.configured(),
      ai: ai_configured,
      ai_configured,
      phone_paging: state.twilio.is_some(),
    }
  }
}

/// Get server capabilities and metadata.
///
/// Unauthenticated metadata describing this deployment's version, edition,
/// enabled capabilities and whether initial setup is needed.
#[utoipa::path(
  get,
  path = "/api/v1/meta",
  tag = "auth",
  responses((status = 200, body = MetaResponse))
)]
async fn get_meta(State(state): State<AppState>) -> ApiResult<Json<MetaResponse>> {
  // Static SQL with no user input
  let needs_setup: bool = sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS (SELECT 1 FROM users LIMIT 1)")
    .fetch_one(&state.db)
    .await?;
  Ok(Json(MetaResponse::from_state(&state, needs_setup)))
}

#[cfg(test)]
mod tests {
  use super::MetaResponse;

  #[test]
  fn meta_response_serializes_camel_case() {
    let meta = MetaResponse {
      version: "0.1.0".to_owned(),
      build_sha: Some("deadbeef".to_owned()),
      edition: "self_hosted",
      billing: false,
      plans: false,
      signup: "open",
      needs_setup: true,
      email: false,
      ai: true,
      ai_configured: true,
      phone_paging: false,
    };
    let value = serde_json::to_value(&meta).unwrap();
    assert_eq!(
      value,
      serde_json::json!({
        "version": "0.1.0",
        "buildSha": "deadbeef",
        "edition": "self_hosted",
        "billing": false,
        "plans": false,
        "signup": "open",
        "needsSetup": true,
        "email": false,
        "ai": true,
        "aiConfigured": true,
        "phonePaging": false,
      })
    );
  }
}
