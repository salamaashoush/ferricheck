//! A second factor for accounts that sign in with a password or a social
//! provider: TOTP, with single-use recovery codes, or a passkey
//! (`passkeys.rs`). A sign-in that owes the
//! second factor leaves a challenge (a short-lived row named by an HTTP-only
//! cookie) instead of a session, and the session starts only once a code
//! passes. Sessions from an organization's own identity provider skip this:
//! the provider asks for its own factors.

use axum::extract::State;
use axum::http::StatusCode;
use axum_extra::TypedHeader;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::headers::UserAgent;
use chrono::Utc;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::auth::{session_cookie, start_session};
use crate::auth::{Actor, Auth, ClientIp, SessionMethod};
use crate::crypto::{hash_token, new_token, verify_password};
use crate::error::{ApiError, ApiResult};
use crate::extract::Json;
use crate::limiter::{self, Quota};
use crate::state::AppState;
use crate::totp;

pub const CHALLENGE_COOKIE: &str = "fc_mfa";
const CHALLENGE_PATH: &str = "/api/v1/auth";
const CHALLENGE_SECONDS: i32 = 300;
/// Wrong codes a challenge takes before it is thrown away: a six-digit
/// code is guessable only with many tries.
const MAX_ATTEMPTS: i16 = 5;
/// Wrong codes an account takes in an hour, through any challenge or
/// session. A correct password mints a new challenge with its own five
/// tries, so this is what holds someone who knows the password.
const FACTOR_FAILURES: Quota = Quota {
  name: "factor",
  limit: 10,
  window: std::time::Duration::from_mins(60),
};
const RECOVERY_CODES: usize = 10;
const ISSUER: &str = "ferricheck";

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(status))
    .routes(routes!(setup, disable))
    .routes(routes!(confirm))
    .routes(routes!(regenerate))
    .routes(routes!(verify))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MfaStatus {
  /// An authenticator app is set up.
  pub enabled: bool,
  /// Passkeys registered, each a second factor too.
  pub passkeys: i64,
  /// Recovery codes not yet used.
  pub recovery_codes_left: i64,
  /// Organizations of yours that require a second factor.
  pub required_by: Vec<String>,
}

/// Get your two-factor status.
#[utoipa::path(get, path = "/api/v1/me/mfa", tag = "auth", responses((status = 200, body = MfaStatus)))]
async fn status(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<MfaStatus>> {
  let user = auth.user()?;
  let row = sqlx::query!(
    r#"SELECT u.totp_enabled_at IS NOT NULL AS "enabled!",
              (SELECT count(*) FROM passkeys p WHERE p.user_id = u.id) AS "passkeys!",
              (SELECT count(*) FROM recovery_codes r WHERE r.user_id = u.id AND r.used_at IS NULL) AS "left!",
              coalesce((SELECT array_agg(o.name ORDER BY o.name) FROM memberships m JOIN organizations o ON o.id = m.org_id
                        WHERE m.user_id = u.id AND o.require_mfa AND m.suspended_at IS NULL), '{}') AS "required_by!"
       FROM users u WHERE u.id = $1"#,
    user
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(MfaStatus {
    enabled: row.enabled,
    passkeys: row.passkeys,
    recovery_codes_left: row.left,
    required_by: row.required_by,
  }))
}

#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
pub struct SetupRequest {
  /// The account's password, when it has one: a borrowed session alone must
  /// not be able to bind someone else's authenticator to the account. An
  /// account without one needs a session started in the last 15 minutes.
  #[serde(default)]
  pub password: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TotpSetup {
  /// Base32, for typing into an authenticator by hand.
  pub secret: String,
  /// `otpauth://` URI.
  pub uri: String,
  /// The URI as a QR code (an SVG data URI).
  pub qr: Option<String>,
}

/// Start enrolling an authenticator.
///
/// Starts enrolling an authenticator. Nothing changes for sign-in until a
/// code from it is confirmed.
#[utoipa::path(post, path = "/api/v1/me/mfa/totp", tag = "auth", request_body = SetupRequest,
  responses((status = 200, body = TotpSetup), (status = 409, description = "Already enabled")))]
async fn setup(
  State(state): State<AppState>,
  auth: Auth,
  Json(body): Json<SetupRequest>,
) -> ApiResult<Json<TotpSetup>> {
  let user = auth.user()?;
  let row = sqlx::query!(
    r#"SELECT email::text AS "email!", totp_enabled_at IS NOT NULL AS "enabled!" FROM users WHERE id = $1"#,
    user
  )
  .fetch_one(&state.db)
  .await?;
  if row.enabled {
    return Err(ApiError::Conflict(
      "two-factor authentication is already on; turn it off first to change authenticators".to_owned(),
    ));
  }
  reauthenticate(&state, &auth, user, body.password).await?;
  let secret = totp::new_secret();
  sqlx::query!(
    "UPDATE users SET totp_secret = $2, totp_last_step = NULL WHERE id = $1 AND totp_enabled_at IS NULL",
    user,
    state.crypto.seal(crate::crypto::Purpose::Totp, &secret)?,
  )
  .execute(&state.db)
  .await?;
  let uri = totp::uri(&secret, ISSUER, &row.email);
  Ok(Json(TotpSetup {
    secret: totp::encode(&secret),
    qr: totp::qr_data_uri(&uri),
    uri,
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CodeRequest {
  /// A code from the authenticator, or (where it says so) a recovery code.
  pub code: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodes {
  /// Shown once. Each signs in once in place of a code.
  pub recovery_codes: Vec<String>,
}

/// Turn on two-factor authentication.
///
/// Turns two-factor authentication on with the first code from the
/// authenticator just enrolled, and signs out every other session.
#[utoipa::path(post, path = "/api/v1/me/mfa/totp/confirm", tag = "auth", request_body = CodeRequest,
  responses((status = 200, body = RecoveryCodes)))]
async fn confirm(
  State(state): State<AppState>,
  auth: Auth,
  Json(body): Json<CodeRequest>,
) -> ApiResult<Json<RecoveryCodes>> {
  let user = auth.user()?;
  let mut tx = state.db.begin().await?;
  let row = sqlx::query!(
    r#"SELECT totp_secret, totp_enabled_at IS NOT NULL AS "enabled!" FROM users WHERE id = $1 FOR UPDATE"#,
    user
  )
  .fetch_one(&mut *tx)
  .await?;
  if row.enabled {
    return Err(ApiError::Conflict("two-factor authentication is already on".to_owned()));
  }
  let sealed = row
    .totp_secret
    .ok_or_else(|| ApiError::Conflict("start setting up an authenticator first".to_owned()))?;
  let secret = state.crypto.open(crate::crypto::Purpose::Totp, &sealed)?;
  let step = totp::verify(&secret, &body.code, Utc::now().timestamp(), None)
    .ok_or_else(|| wrong_code("check that your phone's clock is right and try the newest code"))?;
  sqlx::query!(
    "UPDATE users SET totp_enabled_at = now(), totp_last_step = $2 WHERE id = $1",
    user,
    step
  )
  .execute(&mut *tx)
  .await?;
  let codes = replace_recovery_codes(&mut tx, user).await?;
  if let Actor::User { session_id, .. } = auth.0 {
    sqlx::query!("DELETE FROM sessions WHERE user_id = $1 AND id <> $2", user, session_id)
      .execute(&mut *tx)
      .await?;
    // The code just given is a factor presented in this session.
    sqlx::query!("UPDATE sessions SET second_factor = true WHERE id = $1", session_id)
      .execute(&mut *tx)
      .await?;
  }
  tx.commit().await?;
  Ok(Json(RecoveryCodes { recovery_codes: codes }))
}

/// What removing a second factor takes: a current code or a recovery code,
/// or a passkey verifying you (`ceremonyId` from
/// `POST /api/v1/me/passkeys/verify/options` and the `credential` it
/// answered).
#[derive(Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FactorProof {
  pub code: Option<String>,
  pub ceremony_id: Option<Uuid>,
  /// The `PublicKeyCredential` `get` answered, as its `toJSON()`.
  pub credential: Option<serde_json::Value>,
}

/// Refuses unless `proof` shows it is `user`, inside `tx`, which holds the
/// user's row.
pub(crate) async fn prove(tx: &mut PgConnection, state: &AppState, user: Uuid, proof: FactorProof) -> ApiResult<()> {
  match proof {
    FactorProof {
      ceremony_id: Some(ceremony),
      credential: Some(credential),
      ..
    } => crate::api::passkeys::verified(state, tx, user, ceremony, credential).await,
    FactorProof { code: Some(code), .. } => {
      if check_code(tx, state, user, &code).await? {
        Ok(())
      } else {
        Err(wrong_code("use a current code or a recovery code"))
      }
    },
    _ => Err(ApiError::invalid(
      "code",
      "prove it is you: a current code, a recovery code or one of your passkeys",
    )),
  }
}

/// Turn off two-factor authentication.
///
/// Turns the authenticator app off, given a current code, a recovery code
/// or a passkey verifying you. Refused while an organization you belong to
/// requires a second factor and you have no passkey.
#[utoipa::path(delete, path = "/api/v1/me/mfa/totp", tag = "auth", request_body = FactorProof,
  responses((status = 204), (status = 409, description = "An organization requires it")))]
async fn disable(State(state): State<AppState>, auth: Auth, Json(proof): Json<FactorProof>) -> ApiResult<StatusCode> {
  let user = auth.user()?;
  let mut tx = state.db.begin().await?;
  // The user's row first, as removing a passkey takes it, so the two
  // cannot each count the other's factor and leave the account none.
  sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", user)
    .fetch_one(&mut *tx)
    .await?;
  let passkeys = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM passkeys WHERE user_id = $1) AS "e!""#,
    user
  )
  .fetch_one(&mut *tx)
  .await?;
  if !passkeys {
    refuse_if_required(&mut tx, user).await?;
  }
  prove(&mut tx, &state, user, proof).await?;
  sqlx::query!(
    "UPDATE users SET totp_secret = NULL, totp_enabled_at = NULL, totp_last_step = NULL WHERE id = $1",
    user
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!("DELETE FROM recovery_codes WHERE user_id = $1", user)
    .execute(&mut *tx)
    .await?;
  if !passkeys {
    forget_factor(&mut tx, user).await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Refuses taking away an account's last second factor while an
/// organization it belongs to requires one.
pub(crate) async fn refuse_if_required(conn: &mut PgConnection, user: Uuid) -> ApiResult<()> {
  let requiring = sqlx::query_scalar!(
    "SELECT o.name FROM memberships m JOIN organizations o ON o.id = m.org_id
     WHERE m.user_id = $1 AND o.require_mfa AND m.suspended_at IS NULL ORDER BY o.name LIMIT 1",
    user
  )
  .fetch_optional(&mut *conn)
  .await?;
  match requiring {
    Some(org) => Err(ApiError::Conflict(format!(
      "{org} requires two-factor authentication, so your last second factor stays"
    ))),
    None => Ok(()),
  }
}

/// Whether the account still has a second factor: an authenticator app or
/// a passkey.
pub(crate) async fn factor_left(conn: &mut PgConnection, user: Uuid) -> sqlx::Result<bool> {
  sqlx::query_scalar!(
    r#"SELECT (u.totp_enabled_at IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys p WHERE p.user_id = u.id)) AS "e!"
       FROM users u WHERE u.id = $1"#,
    user
  )
  .fetch_one(&mut *conn)
  .await
}

/// With no factor left, nothing the account signed in with before counts
/// as one if an organization asks for it later.
pub(crate) async fn forget_factor(conn: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
  sqlx::query!("UPDATE sessions SET second_factor = false WHERE user_id = $1", user)
    .execute(&mut *conn)
    .await?;
  sqlx::query!("UPDATE oauth_grants SET second_factor = false WHERE user_id = $1", user)
    .execute(&mut *conn)
    .await?;
  Ok(())
}

/// Holds a change to how the account signs in to proof it is the account's
/// owner at the keyboard: its password, or for an account without one a
/// sign-in in the last 15 minutes. A borrowed session alone must not bind
/// someone else's authenticator.
pub(crate) async fn reauthenticate(state: &AppState, auth: &Auth, user: Uuid, password: String) -> ApiResult<()> {
  let hash = sqlx::query_scalar!("SELECT password_hash FROM users WHERE id = $1", user)
    .fetch_one(&state.db)
    .await?;
  if let Some(hash) = hash {
    crate::api::auth::attempt(state, &format!("reauth:{user}"), "too many attempts, try again later").await?;
    let ok = tokio::task::spawn_blocking(move || verify_password(&password, &hash))
      .await
      .map_err(anyhow::Error::from)?;
    if !ok {
      return Err(ApiError::invalid("password", "the password is wrong"));
    }
  } else if !fresh_session(state, auth).await? {
    // With no password to ask for, a recent sign-in stands in for it.
    return Err(ApiError::Forbidden(
      "sign in again, then change how you sign in within 15 minutes",
    ));
  }
  Ok(())
}

/// Make new recovery codes.
///
/// A fresh set of recovery codes; the old ones stop working.
#[utoipa::path(post, path = "/api/v1/me/mfa/recovery-codes", tag = "auth", request_body = CodeRequest,
  responses((status = 200, body = RecoveryCodes)))]
async fn regenerate(
  State(state): State<AppState>,
  auth: Auth,
  Json(body): Json<CodeRequest>,
) -> ApiResult<Json<RecoveryCodes>> {
  let user = auth.user()?;
  let mut tx = state.db.begin().await?;
  if !check_code(&mut tx, &state, user, &body.code).await? {
    return Err(wrong_code("use a current code from your authenticator"));
  }
  let codes = replace_recovery_codes(&mut tx, user).await?;
  tx.commit().await?;
  Ok(Json(RecoveryCodes { recovery_codes: codes }))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MfaPassed {
  /// Where in the web app to go now.
  pub redirect: String,
}

/// Answer a two-factor challenge.
///
/// Answers the challenge a sign-in left: a code from the authenticator or a
/// recovery code. Starts the session.
#[utoipa::path(post, path = "/api/v1/auth/mfa", tag = "auth", request_body = CodeRequest,
  responses((status = 200, body = MfaPassed), (status = 422, description = "Wrong code")))]
async fn verify(
  State(state): State<AppState>,
  ip: ClientIp,
  agent: Option<TypedHeader<UserAgent>>,
  jar: CookieJar,
  Json(body): Json<CodeRequest>,
) -> ApiResult<(CookieJar, Json<MfaPassed>)> {
  crate::api::auth::attempt(
    &state,
    &format!("mfa:{}", limiter::address(ip.0)),
    "too many attempts, try again in a few minutes",
  )
  .await?;
  let expired = || ApiError::BadRequest("the sign-in expired; start again".to_owned());
  let token = jar.get(CHALLENGE_COOKIE).ok_or_else(expired)?.value().to_owned();
  // Counted before the code is looked at, so a wrong guess always costs one.
  let challenge = sqlx::query!(
    "UPDATE mfa_challenges SET attempts = attempts + 1
     WHERE token_hash = $1 AND expires_at > now() RETURNING id, user_id, method, redirect, attempts",
    hash_token(&token),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(expired)?;
  if challenge.attempts > MAX_ATTEMPTS {
    sqlx::query!("DELETE FROM mfa_challenges WHERE id = $1", challenge.id)
      .execute(&state.db)
      .await?;
    return Err(ApiError::TooMany("too many wrong codes; sign in again"));
  }
  let mut tx = state.db.begin().await?;
  if !check_code(&mut tx, &state, challenge.user_id, &body.code).await? {
    return Err(wrong_code("try the newest code, or a recovery code"));
  }
  let consumed = sqlx::query!("DELETE FROM mfa_challenges WHERE id = $1", challenge.id)
    .execute(&mut *tx)
    .await?;
  if consumed.rows_affected() == 0 {
    return Err(expired());
  }
  tx.commit().await?;
  let method = if challenge.method == "oauth" {
    SessionMethod::OAuth
  } else {
    SessionMethod::Password
  };
  let session = start_session(
    &state,
    challenge.user_id,
    agent.map(|TypedHeader(a)| a.to_string()),
    ip,
    method,
    None,
    true,
  )
  .await?;
  let jar = jar
    .remove(Cookie::build(CHALLENGE_COOKIE).path(CHALLENGE_PATH))
    .add(session_cookie(&state, session));
  Ok((
    jar,
    Json(MfaPassed {
      redirect: challenge.redirect,
    }),
  ))
}

async fn fresh_session(state: &AppState, auth: &Auth) -> ApiResult<bool> {
  let Actor::User { session_id, .. } = &auth.0 else {
    return Ok(false);
  };
  Ok(
    sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND created_at > now() - interval '15 minutes') AS "e!""#,
      session_id
    )
    .fetch_one(&state.db)
    .await?,
  )
}

fn wrong_code(hint: &str) -> ApiError {
  ApiError::invalid("code", format!("that code is not right; {hint}"))
}

/// Whether the account has a second factor that sign-in must ask for.
pub(crate) async fn enrolled(state: &AppState, user: Uuid) -> ApiResult<bool> {
  Ok(
    sqlx::query_scalar!(
      r#"SELECT (totp_enabled_at IS NOT NULL OR EXISTS (SELECT 1 FROM passkeys WHERE user_id = $1)) AS "e!"
         FROM users WHERE id = $1"#,
      user
    )
    .fetch_one(&state.db)
    .await?,
  )
}

/// Leaves a challenge for a sign-in that owes a second factor; the cookie
/// names it.
pub(crate) async fn challenge(
  state: &AppState,
  user: Uuid,
  method: SessionMethod,
  redirect: &str,
) -> ApiResult<Cookie<'static>> {
  let token = new_token("fcm");
  sqlx::query!(
    "INSERT INTO mfa_challenges (user_id, token_hash, method, redirect, expires_at)
     VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5))",
    user,
    hash_token(&token),
    method.as_str(),
    redirect,
    f64::from(CHALLENGE_SECONDS),
  )
  .execute(&state.db)
  .await?;
  Ok(
    Cookie::build((CHALLENGE_COOKIE, token))
      .http_only(true)
      .secure(state.config.cookie_secure())
      .same_site(SameSite::Lax)
      .path(CHALLENGE_PATH)
      .max_age(time::Duration::seconds(i64::from(CHALLENGE_SECONDS)))
      .build(),
  )
}

/// [`accept`], counted against the account's [`FACTOR_FAILURES`]: refused
/// once they are spent, and forgiven by a code that passes.
async fn check_code(conn: &mut PgConnection, state: &AppState, user: Uuid, code: &str) -> ApiResult<bool> {
  let key = format!("factor:{user}");
  if !limiter::take(&state.db, &[(key.clone(), FACTOR_FAILURES)])
    .await?
    .allowed
  {
    return Err(ApiError::TooMany(
      "too many wrong codes for this account; try again later",
    ));
  }
  let passed = accept(conn, state, user, code).await?;
  if passed {
    limiter::forget(&state.db, &key).await?;
  }
  Ok(passed)
}

/// Takes a current TOTP code or an unused recovery code, consuming it. The
/// user's row is locked and the accepted step recorded in the same
/// transaction, so two requests carrying one code cannot both pass.
async fn accept(conn: &mut PgConnection, state: &AppState, user: Uuid, code: &str) -> ApiResult<bool> {
  let Some(row) = sqlx::query!(
    "SELECT totp_secret, totp_last_step FROM users WHERE id = $1 AND totp_enabled_at IS NOT NULL FOR UPDATE",
    user
  )
  .fetch_optional(&mut *conn)
  .await?
  else {
    return Ok(false);
  };
  let Some(sealed) = row.totp_secret else {
    return Ok(false);
  };
  let secret = state.crypto.open(crate::crypto::Purpose::Totp, &sealed)?;
  if let Some(step) = totp::verify(&secret, code, Utc::now().timestamp(), row.totp_last_step) {
    sqlx::query!("UPDATE users SET totp_last_step = $2 WHERE id = $1", user, step)
      .execute(&mut *conn)
      .await?;
    return Ok(true);
  }
  let normalized = normalize_recovery(code);
  if normalized.len() != RECOVERY_LENGTH {
    return Ok(false);
  }
  let consumed = sqlx::query!(
    "UPDATE recovery_codes SET used_at = now() WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL",
    user,
    hash_token(&normalized),
  )
  .execute(&mut *conn)
  .await?;
  Ok(consumed.rows_affected() == 1)
}

const RECOVERY_LENGTH: usize = 10;
/// No 0/o or 1/l, so a code copied by hand reads back.
const RECOVERY_ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";

fn normalize_recovery(code: &str) -> String {
  code
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .map(|c| c.to_ascii_lowercase())
    .collect()
}

async fn replace_recovery_codes(conn: &mut PgConnection, user: Uuid) -> ApiResult<Vec<String>> {
  sqlx::query!("DELETE FROM recovery_codes WHERE user_id = $1", user)
    .execute(&mut *conn)
    .await?;
  let mut codes = Vec::with_capacity(RECOVERY_CODES);
  for _ in 0..RECOVERY_CODES {
    let raw: String = {
      let mut rng = rand::rng();
      (0..RECOVERY_LENGTH)
        .map(|_| char::from(RECOVERY_ALPHABET[rng.random_range(0..RECOVERY_ALPHABET.len())]))
        .collect()
    };
    sqlx::query!(
      "INSERT INTO recovery_codes (user_id, code_hash) VALUES ($1, $2) ON CONFLICT DO NOTHING",
      user,
      hash_token(&raw)
    )
    .execute(&mut *conn)
    .await?;
    codes.push(format!("{}-{}", &raw[..5], &raw[5..]));
  }
  Ok(codes)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn recovery_codes_read_back_however_they_are_typed() {
    assert_eq!(normalize_recovery("ABCDE-fghij"), "abcdefghij");
    assert_eq!(normalize_recovery(" abcde fghij "), "abcdefghij");
    assert_ne!(normalize_recovery("123456").len(), RECOVERY_LENGTH);
  }
}
