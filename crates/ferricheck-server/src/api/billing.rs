//! Billing through Stripe: Checkout to subscribe to the Team plan, the
//! Customer Portal to manage or cancel, and a signed webhook that moves the
//! organization's plan with its subscription. The plan is only ever set
//! from what Stripe reports, never from the browser.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::OrgAction;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::state::AppState;

/// Signatures older than this are replays.
const TOLERANCE_SECONDS: i64 = 300;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(checkout))
    .routes(routes!(portal))
    .routes(routes!(webhook))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Redirect {
  /// Where to send the browser.
  pub url: String,
}

fn stripe(state: &AppState) -> ApiResult<&str> {
  state
    .config
    .stripe_secret_key
    .as_deref()
    .ok_or_else(|| ApiError::Unavailable("billing is not configured on this server".to_owned()))
}

async fn post(state: &AppState, path: &str, form: &[(&str, String)]) -> ApiResult<Value> {
  let key = stripe(state)?;
  let url = format!(
    "{}/v1/{path}",
    state.config.stripe_api_base.as_str().trim_end_matches('/')
  );
  let response = state
    .http
    .post(url)
    .bearer_auth(key)
    .form(form)
    .send()
    .await
    .map_err(anyhow::Error::from)?;
  let status = response.status();
  let body: Value = response.json().await.map_err(anyhow::Error::from)?;
  if !status.is_success() {
    let message = body["error"]["message"]
      .as_str()
      .unwrap_or("Stripe refused the request");
    return Err(ApiError::Unavailable(format!("billing: {message}")));
  }
  Ok(body)
}

/// Start a checkout.
///
/// Starts a Stripe Checkout for the Team plan.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/checkout", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Redirect)))]
async fn checkout(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Redirect>> {
  access.require(OrgAction::BillingManage)?;
  let price = state
    .config
    .stripe_team_price
    .clone()
    .ok_or_else(|| ApiError::Unavailable("billing is not configured on this server".to_owned()))?;
  let org = sqlx::query!(
    "SELECT slug, plan, stripe_customer_id FROM organizations WHERE id = $1",
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  if org.plan != "free" {
    return Err(ApiError::Conflict(
      "this organization already has a paid plan; manage it from billing".to_owned(),
    ));
  }
  let email = match access.actor.user_id() {
    Some(user) => {
      sqlx::query_scalar!(r#"SELECT email::text AS "email!" FROM users WHERE id = $1"#, user)
        .fetch_optional(&state.db)
        .await?
    },
    None => None,
  };
  let back = state.config.link(&format!("/{}/settings/billing", org.slug));
  let mut form = vec![
    ("mode", "subscription".to_owned()),
    ("line_items[0][price]", price),
    ("line_items[0][quantity]", "1".to_owned()),
    ("client_reference_id", access.org_id.to_string()),
    ("subscription_data[metadata][org_id]", access.org_id.to_string()),
    ("success_url", format!("{back}?billing=success")),
    ("cancel_url", back),
  ];
  match (org.stripe_customer_id, email) {
    (Some(customer), _) => form.push(("customer", customer)),
    (None, Some(email)) => form.push(("customer_email", email)),
    (None, None) => {},
  }
  let session = post(&state, "checkout/sessions", &form).await?;
  let url = session["url"]
    .as_str()
    .ok_or_else(|| ApiError::Unavailable("billing: no checkout URL".to_owned()))?;
  crate::api::audit::record(
    &state.db,
    &access,
    "billing.checkout_started",
    &org.slug,
    json!({ "session": session["id"] }),
  )
  .await?;
  Ok(Json(Redirect { url: url.to_owned() }))
}

/// Open the billing portal.
///
/// Opens the Stripe Customer Portal to change or cancel the subscription.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/portal", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Redirect)))]
async fn portal(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Redirect>> {
  access.require(OrgAction::BillingManage)?;
  let org = sqlx::query!(
    "SELECT slug, stripe_customer_id FROM organizations WHERE id = $1",
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  let customer = org
    .stripe_customer_id
    .ok_or_else(|| ApiError::Conflict("this organization has no billing yet".to_owned()))?;
  let session = post(
    &state,
    "billing_portal/sessions",
    &[
      ("customer", customer),
      (
        "return_url",
        state.config.link(&format!("/{}/settings/billing", org.slug)),
      ),
    ],
  )
  .await?;
  let url = session["url"]
    .as_str()
    .ok_or_else(|| ApiError::Unavailable("billing: no portal URL".to_owned()))?;
  Ok(Json(Redirect { url: url.to_owned() }))
}

/// Checks `Stripe-Signature: t=...,v1=...` over `t.payload`.
#[must_use]
pub fn verify(secret: &str, header: &str, payload: &[u8], now: i64) -> bool {
  let mut timestamp = None;
  let mut signatures = Vec::new();
  for part in header.split(',') {
    match part.split_once('=') {
      Some(("t", value)) => timestamp = value.parse::<i64>().ok(),
      Some(("v1", value)) => signatures.extend(hex::decode(value).ok()),
      _ => {},
    }
  }
  let Some(timestamp) = timestamp else { return false };
  if (now - timestamp).abs() > TOLERANCE_SECONDS {
    return false;
  }
  signatures.iter().any(|signature| {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
      return false;
    };
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(payload);
    mac.verify_slice(signature).is_ok()
  })
}

#[derive(Deserialize)]
struct StripeEvent {
  #[serde(rename = "type")]
  kind: String,
  data: StripeData,
}

#[derive(Deserialize)]
struct StripeData {
  object: Value,
}

/// A subscription's status decides the plan: paying (or briefly past due)
/// keeps Team, anything else falls back to Free.
fn plan_for(status: &str) -> &'static str {
  match status {
    "active" | "trialing" | "past_due" => "team",
    _ => "free",
  }
}

/// Receive a billing event.
///
/// Stripe's events. Unauthenticated; the signature is the authentication.
#[utoipa::path(post, path = "/api/v1/billing/webhook", tag = "organizations",
  request_body(content = String, content_type = "application/json", description = "A Stripe event"),
  responses((status = 204)))]
async fn webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
  let secret = state
    .config
    .stripe_webhook_secret
    .as_deref()
    .ok_or_else(|| ApiError::Unavailable("billing is not configured on this server".to_owned()))?;
  let signature = headers
    .get("stripe-signature")
    .and_then(|v| v.to_str().ok())
    .unwrap_or("");
  if !verify(secret, signature, &body, Utc::now().timestamp()) {
    return Err(ApiError::BadRequest("bad signature".to_owned()));
  }
  let event: StripeEvent = serde_json::from_slice(&body).map_err(|e| ApiError::BadRequest(e.to_string()))?;
  let object = &event.data.object;
  match event.kind.as_str() {
    "checkout.session.completed" => {
      let Some(org) = object["client_reference_id"]
        .as_str()
        .and_then(|id| id.parse::<Uuid>().ok())
      else {
        return Ok(StatusCode::NO_CONTENT);
      };
      apply(
        &state,
        org,
        object["customer"].as_str(),
        object["subscription"].as_str(),
        "active",
        &event.kind,
      )
      .await?;
    },
    "customer.subscription.created" | "customer.subscription.updated" | "customer.subscription.deleted" => {
      let status = if event.kind.ends_with("deleted") {
        "canceled"
      } else {
        object["status"].as_str().unwrap_or("")
      };
      let org = match object["metadata"]["org_id"]
        .as_str()
        .and_then(|id| id.parse::<Uuid>().ok())
      {
        Some(org) => Some(org),
        None => match object["customer"].as_str() {
          Some(customer) => {
            sqlx::query_scalar!("SELECT id FROM organizations WHERE stripe_customer_id = $1", customer)
              .fetch_optional(&state.db)
              .await?
          },
          None => None,
        },
      };
      if let Some(org) = org {
        apply(
          &state,
          org,
          object["customer"].as_str(),
          object["id"].as_str(),
          status,
          &event.kind,
        )
        .await?;
      }
    },
    _ => {},
  }
  Ok(StatusCode::NO_CONTENT)
}

async fn apply(
  state: &AppState,
  org: Uuid,
  customer: Option<&str>,
  subscription: Option<&str>,
  status: &str,
  event: &str,
) -> ApiResult<()> {
  let plan = plan_for(status);
  let mut tx = state.db.begin().await?;
  // Enterprise is set by staff and outranks whatever Stripe says.
  let changed = sqlx::query_scalar!(
    r#"UPDATE organizations SET
         plan = CASE WHEN plan = 'enterprise' THEN plan ELSE $2 END,
         stripe_customer_id = coalesce($3, stripe_customer_id),
         stripe_subscription_id = CASE WHEN $2 = 'free' THEN NULL ELSE coalesce($4, stripe_subscription_id) END,
         billing_status = $5
       WHERE id = $1 RETURNING plan"#,
    org,
    plan,
    customer,
    subscription,
    status,
  )
  .fetch_optional(&mut *tx)
  .await?;
  if let Some(plan) = changed {
    crate::api::audit::write(
      &mut *tx,
      crate::api::audit::Scope::Org(org),
      crate::api::audit::Actor::SYSTEM,
      "billing.changed",
      plan,
      json!({ "event": event, "status": status }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sign(secret: &str, timestamp: i64, payload: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{timestamp}.").as_bytes());
    mac.update(payload);
    format!("t={timestamp},v1={}", hex::encode(mac.finalize().into_bytes()))
  }

  #[test]
  fn verifies_stripe_signatures() {
    let header = sign("whsec_test", 1_700_000_000, b"{}");
    assert!(verify("whsec_test", &header, b"{}", 1_700_000_010));
    assert!(!verify("whsec_other", &header, b"{}", 1_700_000_010));
    assert!(!verify("whsec_test", &header, b"{ }", 1_700_000_010));
    assert!(
      !verify("whsec_test", &header, b"{}", 1_700_000_000 + 3_600),
      "replays are refused"
    );
  }

  #[test]
  fn plans_follow_subscription_status() {
    assert_eq!(plan_for("active"), "team");
    assert_eq!(plan_for("past_due"), "team");
    assert_eq!(plan_for("canceled"), "free");
    assert_eq!(plan_for("incomplete_expired"), "free");
  }
}
