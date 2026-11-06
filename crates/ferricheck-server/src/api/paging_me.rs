//! How the caller is paged when an escalation policy or a schedule reaches
//! them: email to their account's address, push to each browser they turn
//! it on in, and rules saying which and after how long for urgent
//! (critical and major) and not urgent (minor) incidents.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::Auth;
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::notify::push;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_paging))
    .routes(routes!(set_rules))
    .routes(routes!(add_browser))
    .routes(routes!(remove_browser))
    .routes(routes!(test_push))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
  /// `email` or `push`.
  pub method: String,
  /// 0 to 60.
  pub after_minutes: u32,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
  /// Critical and major incidents.
  pub urgent: Vec<Rule>,
  /// Minor incidents.
  pub not_urgent: Vec<Rule>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Browser {
  pub id: Uuid,
  pub label: String,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MyPaging {
  /// With none of its own for an urgency, a person is emailed at once.
  pub rules: Rules,
  pub browsers: Vec<Browser>,
  /// The server's key, for a browser's `applicationServerKey`.
  pub push_key: String,
  pub email: String,
}

fn default_rules() -> Vec<Rule> {
  vec![Rule {
    method: "email".to_owned(),
    after_minutes: 0,
  }]
}

async fn load(state: &AppState, user: Uuid) -> ApiResult<MyPaging> {
  let rows = sqlx::query!(
    "SELECT urgency, method, after_minutes FROM notification_rules WHERE user_id = $1 ORDER BY after_minutes, method",
    user
  )
  .fetch_all(&state.db)
  .await?;
  let of = |urgency: &str| {
    let rules: Vec<Rule> = rows
      .iter()
      .filter(|row| row.urgency == urgency)
      .map(|row| Rule {
        method: row.method.clone(),
        after_minutes: u32::try_from(row.after_minutes).unwrap_or(0),
      })
      .collect();
    if rules.is_empty() { default_rules() } else { rules }
  };
  let browsers = sqlx::query_as!(
    Browser,
    "SELECT id, label, created_at, last_used_at FROM push_subscriptions WHERE user_id = $1 ORDER BY created_at",
    user
  )
  .fetch_all(&state.db)
  .await?;
  let email = sqlx::query_scalar!(r#"SELECT email::text AS "email!" FROM users WHERE id = $1"#, user)
    .fetch_one(&state.db)
    .await?;
  Ok(MyPaging {
    rules: Rules {
      urgent: of("urgent"),
      not_urgent: of("not_urgent"),
    },
    browsers,
    push_key: push::public_key(state.push.key(state).await?),
    email,
  })
}

/// Get how you are paged.
#[utoipa::path(get, path = "/api/v1/me/paging", tag = "auth", responses((status = 200, body = MyPaging)))]
async fn get_paging(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<MyPaging>> {
  Ok(Json(load(&state, auth.user()?).await?))
}

fn check(rules: &[Rule], field: &str, browsers: i64) -> ApiResult<()> {
  if rules.is_empty() || rules.len() > 4 {
    return Err(ApiError::invalid(field, "between 1 and 4 ways to be reached"));
  }
  if let Some(rule) = rules
    .iter()
    .find(|r| !matches!(r.method.as_str(), "email" | "push") || r.after_minutes > 60)
  {
    return Err(ApiError::invalid(
      field,
      format!(
        "{} after {} minutes is not a way to be reached: email or push, within an hour",
        rule.method, rule.after_minutes
      ),
    ));
  }
  if browsers == 0 && rules.iter().all(|r| r.method == "push") {
    return Err(ApiError::invalid(
      field,
      "no browser has push on, so nothing would reach you: turn it on here first, or keep email",
    ));
  }
  Ok(())
}

/// Replace your paging rules.
///
/// Replaces the caller's rules for both urgencies.
#[utoipa::path(put, path = "/api/v1/me/paging/rules", tag = "auth", request_body = Rules,
  responses((status = 200, body = MyPaging)))]
async fn set_rules(State(state): State<AppState>, auth: Auth, Json(input): Json<Rules>) -> ApiResult<Json<MyPaging>> {
  let user = auth.user()?;
  let browsers = sqlx::query_scalar!(
    r#"SELECT count(*) AS "n!" FROM push_subscriptions WHERE user_id = $1"#,
    user
  )
  .fetch_one(&state.db)
  .await?;
  check(&input.urgent, "urgent", browsers)?;
  check(&input.not_urgent, "notUrgent", browsers)?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("DELETE FROM notification_rules WHERE user_id = $1", user)
    .execute(&mut *tx)
    .await?;
  for (urgency, rules) in [("urgent", &input.urgent), ("not_urgent", &input.not_urgent)] {
    for rule in rules {
      sqlx::query!(
        "INSERT INTO notification_rules (user_id, urgency, method, after_minutes) VALUES ($1, $2, $3, $4)
         ON CONFLICT (user_id, urgency, method) DO UPDATE SET after_minutes = least(notification_rules.after_minutes, EXCLUDED.after_minutes)",
        user,
        urgency,
        rule.method,
        i32::try_from(rule.after_minutes).unwrap_or(0),
      )
      .execute(&mut *tx)
      .await?;
    }
  }
  tx.commit().await?;
  Ok(Json(load(&state, user).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInput {
  /// The push service's URL for this browser, from `PushSubscription`.
  pub endpoint: String,
  pub keys: BrowserKeys,
  /// What the person calls it: "Chrome on a Mac".
  #[serde(default)]
  pub label: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct BrowserKeys {
  pub p256dh: String,
  pub auth: String,
}

/// Turn on push in a browser.
///
/// Turns push on for a browser, or renews it when it subscribed before.
#[utoipa::path(post, path = "/api/v1/me/paging/browsers", tag = "auth", request_body = BrowserInput,
  responses((status = 201, body = MyPaging)))]
async fn add_browser(
  State(state): State<AppState>,
  auth: Auth,
  Json(input): Json<BrowserInput>,
) -> ApiResult<(StatusCode, Json<MyPaging>)> {
  let user = auth.user()?;
  let endpoint = input.endpoint.trim();
  if !endpoint.starts_with("https://") {
    return Err(ApiError::invalid(
      "endpoint",
      "a push service's address starts with https://",
    ));
  }
  crate::egress::check_url(endpoint, state.config.allow_private_egress)
    .map_err(|m| ApiError::invalid("endpoint", m))?;
  let keys = push::Keys {
    p256dh: input.keys.p256dh,
    auth: input.keys.auth,
  };
  push::encrypt(&keys, b"{}").map_err(|_| ApiError::invalid("keys", "these are not a browser's push keys"))?;
  let label: String = input.label.trim().chars().take(80).collect();
  sqlx::query!(
    "INSERT INTO push_subscriptions (user_id, endpoint, keys, label) VALUES ($1, $2, $3, $4)
     ON CONFLICT (endpoint) DO UPDATE SET user_id = EXCLUDED.user_id, keys = EXCLUDED.keys, label = EXCLUDED.label",
    user,
    endpoint,
    state.crypto.seal_json(Purpose::PushSubscription, &keys)?,
    label,
  )
  .execute(&state.db)
  .await?;
  Ok((StatusCode::CREATED, Json(load(&state, user).await?)))
}

/// Turn off push in a browser.
///
/// Turns push off for a browser.
#[utoipa::path(delete, path = "/api/v1/me/paging/browsers/{id}", tag = "auth", params(("id" = Uuid, Path)),
  responses((status = 204)))]
async fn remove_browser(State(state): State<AppState>, auth: Auth, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
  let user = auth.user()?;
  let deleted = sqlx::query!(
    "DELETE FROM push_subscriptions WHERE id = $1 AND user_id = $2",
    id,
    user
  )
  .execute(&state.db)
  .await?;
  if deleted.rows_affected() == 0 {
    return Err(ApiError::NotFound("browser"));
  }
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PushTest {
  pub delivered: u32,
  /// What each browser that did not take it answered.
  pub failed: Vec<String>,
}

/// Send yourself a test page.
///
/// Pushes a test page to every browser the caller turned push on in.
#[utoipa::path(post, path = "/api/v1/me/paging/test", tag = "auth", responses((status = 200, body = PushTest)))]
async fn test_push(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<PushTest>> {
  let user = auth.user()?;
  let subscriptions = sqlx::query!(
    "SELECT endpoint, keys, label FROM push_subscriptions WHERE user_id = $1",
    user
  )
  .fetch_all(&state.db)
  .await?;
  if subscriptions.is_empty() {
    return Err(ApiError::Unprocessable("no browser has push on".to_owned()));
  }
  let body = serde_json::to_vec(&json!({
    "title": "This is a test page. If you can read it, push reaches you.",
    "body": "ferricheck",
    "url": state.config.link("/account/paging"),
    "tag": "test",
  }))
  .map_err(anyhow::Error::from)?;
  let contact = state.config.public_url.to_string();
  let signer = state.push.key(&state).await?;
  let mut result = PushTest {
    delivered: 0,
    failed: Vec::new(),
  };
  for subscription in subscriptions {
    let keys: push::Keys = state.crypto.open_json(Purpose::PushSubscription, &subscription.keys)?;
    let encrypted = push::encrypt(&keys, &body)?;
    let authorization = push::authorization(signer, &subscription.endpoint, &contact)?;
    let sent = crate::notify::deliver::send(
      state
        .egress
        .post(&subscription.endpoint)
        .header("TTL", "60")
        .header("Urgency", "high")
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("Authorization", authorization)
        .body(encrypted),
    )
    .await;
    match sent {
      Ok(_) => result.delivered += 1,
      Err(failure) => result
        .failed
        .push(format!("{}: {}", subscription.label, failure.message)),
    }
  }
  Ok(Json(result))
}
