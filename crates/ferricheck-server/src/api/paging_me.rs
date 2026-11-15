//! How the caller is paged when an escalation policy or a schedule reaches
//! them: email to their account's address, push to each browser they turn
//! it on in, texts and calls to a phone number they proved by a code
//! (where the server pages by phone), and rules saying which and after how
//! long for urgent (critical and major) and not urgent (minor) incidents.

use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit;
use crate::auth::{Auth, Client};
use crate::crypto::Purpose;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::limiter::{self, Quota};
use crate::notify::push;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(get_paging))
    .routes(routes!(set_rules))
    .routes(routes!(add_browser))
    .routes(routes!(remove_browser))
    .routes(routes!(test_push))
    .routes(routes!(set_phone, remove_phone))
    .routes(routes!(verify_phone))
}

/// A code is good for ten minutes and five tries.
const CODE_MINUTES: i32 = 10;
const CODE_TRIES: i16 = 5;
/// Codes texted to one person in an hour.
const CODES: Quota = Quota {
  name: "phone-codes",
  limit: 5,
  window: std::time::Duration::from_hours(1),
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
  /// `email`, `push`, `sms` or `voice`.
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
pub struct Phone {
  /// E.164: `+15551234567`.
  pub number: String,
  /// The code texted to it was entered; until then nothing is sent to it
  /// but codes.
  pub verified: bool,
  /// It texted STOP, so it is called but not texted until it texts START.
  pub opted_out: bool,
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
  /// This server pages by SMS and voice call.
  pub phone_paging: bool,
  /// The number texts and calls go to, when this server pages by phone and
  /// one was given.
  pub phone: Option<Phone>,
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
  let phone = if state.twilio.is_some() {
    sqlx::query!(
      "SELECT number, verified_at IS NOT NULL AS \"verified!\", opted_out_at IS NOT NULL AS \"opted_out!\"
       FROM phone_numbers WHERE user_id = $1",
      user
    )
    .fetch_optional(&state.db)
    .await?
    .map(|row| Phone {
      number: row.number,
      verified: row.verified,
      opted_out: row.opted_out,
    })
  } else {
    None
  };
  Ok(MyPaging {
    rules: Rules {
      urgent: of("urgent"),
      not_urgent: of("not_urgent"),
    },
    browsers,
    push_key: push::public_key(state.push.key(state).await?),
    email,
    phone_paging: state.twilio.is_some(),
    phone,
  })
}

/// Get how you are paged.
#[utoipa::path(get, path = "/api/v1/me/paging", tag = "auth", responses((status = 200, body = MyPaging)))]
async fn get_paging(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<MyPaging>> {
  Ok(Json(load(&state, auth.user()?).await?))
}

/// What reaches the person: their browsers with push on, and whether they
/// have a verified number on a server that pages by phone.
struct Reach {
  browsers: i64,
  phone: bool,
}

fn check(rules: &[Rule], field: &str, reach: &Reach) -> ApiResult<()> {
  if rules.is_empty() || rules.len() > 4 {
    return Err(ApiError::invalid(field, "between 1 and 4 ways to be reached"));
  }
  if let Some(rule) = rules
    .iter()
    .find(|r| !matches!(r.method.as_str(), "email" | "push" | "sms" | "voice") || r.after_minutes > 60)
  {
    return Err(ApiError::invalid(
      field,
      format!(
        "{} after {} minutes is not a way to be reached: email, push, sms or voice, within an hour",
        rule.method, rule.after_minutes
      ),
    ));
  }
  if !reach.phone && rules.iter().any(|r| matches!(r.method.as_str(), "sms" | "voice")) {
    return Err(ApiError::invalid(
      field,
      "texts and calls need a verified phone number: add yours and enter the code it is sent",
    ));
  }
  let browsers = reach.browsers;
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
  let phone = state.twilio.is_some()
    && sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM phone_numbers WHERE user_id = $1 AND verified_at IS NOT NULL) AS "x!""#,
      user
    )
    .fetch_one(&state.db)
    .await?;
  let reach = Reach { browsers, phone };
  check(&input.urgent, "urgent", &reach)?;
  check(&input.not_urgent, "notUrgent", &reach)?;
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

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PhoneInput {
  /// In international form: `+`, the country code and the number.
  pub number: String,
}

fn twilio(state: &AppState) -> ApiResult<&crate::phone::Twilio> {
  state.twilio.as_ref().ok_or(ApiError::NotFound("route"))
}

/// Pages that would reach nobody once the number is no longer verified
/// fall back to email: texts and calls come off the rules.
async fn drop_phone_rules(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, user: Uuid) -> sqlx::Result<()> {
  sqlx::query!(
    "DELETE FROM notification_rules WHERE user_id = $1 AND method IN ('sms', 'voice')",
    user
  )
  .execute(&mut **tx)
  .await?;
  Ok(())
}

/// Set your phone number.
///
/// Texts a code to the number, which verifying it with takes; a number
/// already verified for the caller is left as it is.
#[utoipa::path(put, path = "/api/v1/me/paging/phone", tag = "auth", request_body = PhoneInput,
  responses((status = 200, body = MyPaging), (status = 409), (status = 429)))]
async fn set_phone(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(input): Json<PhoneInput>,
) -> ApiResult<Json<MyPaging>> {
  let user = auth.user()?;
  let twilio = twilio(&state)?;
  let number = crate::phone::normalize(&input.number).ok_or_else(|| {
    ApiError::invalid(
      "number",
      "a number in international form: + and the country code, then the number",
    )
  })?;
  let taken = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM phone_numbers WHERE number = $1 AND verified_at IS NOT NULL AND user_id <> $2) AS "x!""#,
    number,
    user
  )
  .fetch_one(&state.db)
  .await?;
  if taken {
    return Err(ApiError::Conflict(
      "that number is verified for another account".to_owned(),
    ));
  }
  let kept = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM phone_numbers WHERE user_id = $1 AND number = $2 AND verified_at IS NOT NULL) AS "x!""#,
    user,
    number
  )
  .fetch_one(&state.db)
  .await?;
  if kept {
    return Ok(Json(load(&state, user).await?));
  }
  if !limiter::take(&state.db, &[(format!("phone-code:{user}"), CODES)])
    .await?
    .allowed
  {
    return Err(ApiError::TooMany("five codes an hour: try again later"));
  }
  let code = format!("{:06}", rand::rng().random_range(0..1_000_000_u32));
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "INSERT INTO phone_numbers (user_id, number, code_hash, code_expires_at)
     VALUES ($1, $2, $3, now() + make_interval(mins => $4))
     ON CONFLICT (user_id) DO UPDATE SET number = EXCLUDED.number, verified_at = NULL, opted_out_at = NULL,
       code_hash = EXCLUDED.code_hash, code_expires_at = EXCLUDED.code_expires_at, code_attempts = 0",
    user,
    number,
    crate::crypto::hash_token(&code),
    CODE_MINUTES,
  )
  .execute(&mut *tx)
  .await?;
  drop_phone_rules(&mut tx, user).await?;
  audit::write(
    &mut *tx,
    audit::Scope::MemberOrgs(user),
    crate::api::auth::person(user, "session", &client),
    "phone.added",
    user,
    json!({ "number": number }),
  )
  .await?;
  twilio
    .text(
      &number,
      &format!("Your ferricheck code is {code}. It expires in {CODE_MINUTES} minutes."),
      None,
    )
    .await
    .map_err(|refused| ApiError::invalid("number", format!("the code could not be texted: {refused}")))?;
  tx.commit().await?;
  Ok(Json(load(&state, user).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CodeInput {
  pub code: String,
}

/// Verify your phone number.
///
/// Takes the code texted to the number; texts and calls can then page you.
#[utoipa::path(post, path = "/api/v1/me/paging/phone/verify", tag = "auth", request_body = CodeInput,
  responses((status = 200, body = MyPaging), (status = 409)))]
async fn verify_phone(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(input): Json<CodeInput>,
) -> ApiResult<Json<MyPaging>> {
  let user = auth.user()?;
  twilio(&state)?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT number, verified_at IS NOT NULL AS "verified!", code_hash,
              code_expires_at > now() AS "live?", code_attempts
       FROM phone_numbers WHERE user_id = $1 FOR UPDATE"#,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(|| ApiError::invalid("code", "add a phone number first"))?;
  if row.verified {
    return Ok(Json(load(&state, user).await?));
  }
  let Some(hash) = row
    .code_hash
    .filter(|_| row.live == Some(true) && row.code_attempts < CODE_TRIES)
  else {
    return Err(ApiError::invalid("code", "that code has expired: send a new one"));
  };
  if crate::crypto::hash_token(input.code.trim()) != hash {
    sqlx::query!(
      "UPDATE phone_numbers SET code_attempts = code_attempts + 1 WHERE user_id = $1",
      user
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    return Err(ApiError::invalid("code", "that is not the code the number was sent"));
  }
  let verified = sqlx::query!(
    "UPDATE phone_numbers SET verified_at = now(), code_hash = NULL, code_expires_at = NULL, code_attempts = 0
     WHERE user_id = $1",
    user
  )
  .execute(&mut *tx)
  .await;
  match verified {
    Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
      return Err(ApiError::Conflict(
        "that number is verified for another account".to_owned(),
      ));
    },
    other => other?,
  };
  audit::write(
    &mut *tx,
    audit::Scope::MemberOrgs(user),
    crate::api::auth::person(user, "session", &client),
    "phone.verified",
    user,
    json!({ "number": row.number }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(load(&state, user).await?))
}

/// Remove your phone number.
///
/// Texts and calls stop paging the caller; a rule left with no other way
/// to reach them falls back to email.
#[utoipa::path(delete, path = "/api/v1/me/paging/phone", tag = "auth", responses((status = 204), (status = 404)))]
async fn remove_phone(State(state): State<AppState>, auth: Auth, client: Client) -> ApiResult<StatusCode> {
  let user = auth.user()?;
  twilio(&state)?;
  let mut tx = state.db.begin().await?;
  let removed = sqlx::query_scalar!("DELETE FROM phone_numbers WHERE user_id = $1 RETURNING number", user)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound("phone number"))?;
  drop_phone_rules(&mut tx, user).await?;
  audit::write(
    &mut *tx,
    audit::Scope::MemberOrgs(user),
    crate::api::auth::person(user, "session", &client),
    "phone.removed",
    user,
    json!({ "number": removed }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}
