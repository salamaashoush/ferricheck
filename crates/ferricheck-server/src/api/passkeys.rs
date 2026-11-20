//! Passkeys: `WebAuthn` credentials through `webauthn_rp`, each requiring
//! user verification (a PIN or biometric on the authenticator), so one is
//! both factors at once. Registering one, signing in with one, or answering
//! a password sign-in's challenge with one presents a second factor, which
//! is what an organization requiring two-factor asks for. Sign-in takes
//! discoverable credentials, so no address is typed; organizations that
//! require single sign-on still refuse it for their domains, as they refuse
//! a password.
//!
//! For someone signed in, the library's ceremony state stays on the server
//! (`passkey_ceremonies`), single use and five minutes long. Starting a
//! sign-in needs no account, so it keeps nothing: the state goes back in an
//! HTTP-only cookie sealed under the operator key, naming the relying party
//! and its expiry, so it cannot be altered, moved to another site, or kept.
//! Finishing with a passkey this site holds records its challenge as spent
//! (`passkey_sign_ins_spent`, until ten minutes past the expiry) before the
//! answer is checked, so neither a replay nor a second try at a failed
//! answer passes. Nothing anyone starts can then
//! touch another sign-in or write a row. The user handle is the account's
//! id.

use axum::extract::State;
use axum::http::StatusCode;
use axum_extra::TypedHeader;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::headers::UserAgent;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;
use webauthn_rp::bin::{Decode, Encode};
use webauthn_rp::request::auth::{AllowedCredential, AllowedCredentials, AuthenticationVerificationOptions};
use webauthn_rp::request::register::{
  Nickname, PublicKeyCredentialUserEntity, RegistrationVerificationOptions, UserHandle16, Username,
};
use webauthn_rp::request::{
  AsciiDomain, Credentials, PublicKeyCredentialDescriptor, RpId, TimedCeremony, UserVerificationRequirement,
};
use webauthn_rp::response::auth::ser_relaxed::{
  DiscoverableAuthenticationRelaxed16, NonDiscoverableAuthenticationRelaxed16,
};
use webauthn_rp::response::register::ser_relaxed::RegistrationRelaxed;
use webauthn_rp::response::register::{CompressedPubKey, DynamicState, StaticState};
use webauthn_rp::response::{AuthTransports, CredentialId};
use webauthn_rp::{
  AuthenticatedCredential, DiscoverableAuthenticationServerState, DiscoverableCredentialRequestOptions,
  NonDiscoverableAuthenticationServerState, NonDiscoverableCredentialRequestOptions,
  PublicKeyCredentialCreationOptions, RegistrationServerState,
};

use crate::api::audit::{self, Scope};
use crate::api::auth::{load_me, person, session_cookie, start_session};
use crate::api::mfa::CHALLENGE_COOKIE;
use crate::api::types::{Page, required};
use crate::auth::{Actor, Auth, Client, ClientIp, SessionMethod};
use crate::crypto::{Purpose, hash_token};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::limiter;
use crate::state::AppState;

const SIGN_IN_COOKIE: &str = "fc_passkey";
const COOKIE_PATH: &str = "/api/v1/auth";
const CEREMONY_SECONDS: i32 = 300;

/// A sign-in's ceremony as the client carries it, sealed under the
/// operator key with [`Purpose::PasskeySignIn`].
#[derive(Debug, Serialize, Deserialize)]
pub struct SealedSignIn {
  /// The relying party it was started for.
  pub rp: String,
  pub expires_at: DateTime<Utc>,
  /// The library's encoded state, base64.
  pub state: String,
}

/// A stored key, as the library reads it back.
type Key = CompressedPubKey<[u8; 32], [u8; 32], [u8; 48], Vec<u8>>;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(list_passkeys, finish_registration))
    .routes(routes!(start_registration))
    .routes(routes!(rename_passkey, remove_passkey))
    .routes(routes!(verify_options))
    .routes(routes!(sign_in_options))
    .routes(routes!(sign_in))
    .routes(routes!(second_factor_options))
    .routes(routes!(second_factor))
}

/// The relying party: the web app's own host, and its origin, the only one
/// a ceremony is accepted from.
struct Party {
  id: RpId,
  origins: [String; 1],
}

impl Party {
  fn of(state: &AppState) -> ApiResult<Self> {
    let host = state
      .config
      .public_url
      .host_str()
      .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("the public URL names no host")))?;
    let domain = AsciiDomain::try_from(host.to_owned())
      .map_err(|error| ApiError::Internal(anyhow::anyhow!("passkeys for {host}: {error}")))?;
    Ok(Self {
      id: RpId::Domain(domain),
      origins: [state.config.public_origin()],
    })
  }

  fn registration(&self) -> RegistrationVerificationOptions<'_, '_, String, String> {
    RegistrationVerificationOptions {
      allowed_origins: &self.origins,
      ..RegistrationVerificationOptions::default()
    }
  }

  fn authentication(&self) -> AuthenticationVerificationOptions<'_, '_, String, String> {
    AuthenticationVerificationOptions {
      allowed_origins: &self.origins,
      ..AuthenticationVerificationOptions::default()
    }
  }
}

fn handle(user: Uuid) -> UserHandle16 {
  match UserHandle16::decode(*user.as_bytes()) {
    Ok(handle) => handle,
    Err(never) => match never {},
  }
}

fn refused(error: impl std::fmt::Display) -> ApiError {
  ApiError::invalid("credential", format!("the passkey was not accepted: {error}"))
}

fn internal(error: impl std::fmt::Display) -> ApiError {
  ApiError::Internal(anyhow::anyhow!("passkeys: {error}"))
}

/// A stored passkey, as a ceremony checks it.
struct Stored {
  id: Uuid,
  user_id: Uuid,
  credential_id: Vec<u8>,
  static_state: Vec<u8>,
  dynamic_state: Vec<u8>,
}

impl Stored {
  /// Checks a sign-in against this key with `verify`, then keeps the key's
  /// counter and flags as they now stand and when it was used.
  async fn check(
    &self,
    conn: &mut PgConnection,
    verify: impl FnOnce(&mut AuthenticatedCredential<'_, '_, 16, Key>) -> ApiResult<bool>,
  ) -> ApiResult<()> {
    let user = handle(self.user_id);
    let id = CredentialId::<&[u8]>::decode(&self.credential_id).map_err(internal)?;
    let static_state = StaticState::<Key>::decode(&self.static_state).map_err(internal)?;
    let dynamic: [u8; 7] = self.dynamic_state.as_slice().try_into().map_err(internal)?;
    let dynamic_state = DynamicState::decode(dynamic).map_err(internal)?;
    let mut credential = AuthenticatedCredential::new(id, &user, static_state, dynamic_state).map_err(internal)?;
    verify(&mut credential)?;
    let now = credential.dynamic_state().encode().map_err(internal)?;
    sqlx::query!(
      "UPDATE passkeys SET dynamic_state = $2, last_used_at = now() WHERE id = $1",
      self.id,
      &now[..],
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
  }
}

async fn stored(conn: &mut PgConnection, credential_id: &[u8]) -> ApiResult<Stored> {
  sqlx::query_as!(
    Stored,
    "SELECT id, user_id, credential_id, static_state, dynamic_state FROM passkeys WHERE credential_id = $1
     FOR UPDATE",
    credential_id,
  )
  .fetch_optional(&mut *conn)
  .await?
  .ok_or_else(|| refused("this site holds no such passkey"))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyView {
  pub id: Uuid,
  pub name: String,
  pub created_at: DateTime<Utc>,
  pub last_used_at: Option<DateTime<Utc>>,
}

/// List your passkeys.
#[utoipa::path(get, path = "/api/v1/me/passkeys", tag = "auth", responses((status = 200, body = Page<PasskeyView>)))]
async fn list_passkeys(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Page<PasskeyView>>> {
  let user = auth.user()?;
  Ok(Json(Page::all(
    sqlx::query_as!(
      PasskeyView,
      "SELECT id, name, created_at, last_used_at FROM passkeys WHERE user_id = $1 ORDER BY created_at",
      user
    )
    .fetch_all(&state.db)
    .await?,
  )))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyCeremony {
  /// Names this registration when finishing it.
  pub ceremony_id: Option<Uuid>,
  /// The options in the JSON form `WebAuthn` defines
  /// (`PublicKeyCredentialCreationOptionsJSON` or
  /// `PublicKeyCredentialRequestOptionsJSON`), which
  /// `PublicKeyCredential.parseCreationOptionsFromJSON` and
  /// `parseRequestOptionsFromJSON` read.
  pub options: Value,
}

/// Start adding a passkey.
///
/// Answers the options for `navigator.credentials.create`. Like setting up
/// an authenticator, it needs the account's password, or a sign-in in the
/// last 15 minutes for an account without one.
#[utoipa::path(post, path = "/api/v1/me/passkeys/options", tag = "auth",
  request_body = crate::api::mfa::SetupRequest, responses((status = 200, body = PasskeyCeremony)))]
async fn start_registration(
  State(state): State<AppState>,
  auth: Auth,
  Json(body): Json<crate::api::mfa::SetupRequest>,
) -> ApiResult<Json<PasskeyCeremony>> {
  let user = auth.user()?;
  crate::api::mfa::reauthenticate(&state, &auth, user, body.password).await?;
  let row = sqlx::query!(r#"SELECT email::text AS "email!", name FROM users WHERE id = $1"#, user)
    .fetch_one(&state.db)
    .await?;
  let held = sqlx::query!(
    "SELECT credential_id, transports FROM passkeys WHERE user_id = $1",
    user
  )
  .fetch_all(&state.db)
  .await?;
  let mut exclude = Vec::with_capacity(held.len());
  for key in held {
    exclude.push(PublicKeyCredentialDescriptor {
      id: CredentialId::<Vec<u8>>::decode(key.credential_id).map_err(internal)?,
      transports: AuthTransports::decode(u8::try_from(key.transports).map_err(internal)?).map_err(internal)?,
    });
  }
  let party = Party::of(&state)?;
  let id = handle(user);
  let name: String = row.email.chars().take(64).collect();
  let display: String = row.name.chars().take(64).collect();
  let entity = PublicKeyCredentialUserEntity {
    name: Username::try_from(name.as_str()).map_err(internal)?,
    id: &id,
    display_name: Nickname::try_from(display.as_str()).ok(),
  };
  let (server, client) = PublicKeyCredentialCreationOptions::passkey(&party.id, entity, exclude)
    .start_ceremony()
    .map_err(internal)?;
  let ceremony = sqlx::query_scalar!(
    "INSERT INTO passkey_ceremonies (kind, user_id, state, expires_at)
     VALUES ('register', $1, $2, now() + make_interval(secs => $3)) RETURNING id",
    user,
    server.encode().map_err(internal)?,
    f64::from(CEREMONY_SECONDS),
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(PasskeyCeremony {
    ceremony_id: Some(ceremony),
    options: serde_json::to_value(&client).map_err(internal)?,
  }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyRegistration {
  pub ceremony_id: Uuid,
  /// What to call it, such as the device it lives on.
  pub name: String,
  /// The `PublicKeyCredential` `create` answered, as its `toJSON()`.
  pub credential: Value,
}

/// Add a passkey.
///
/// Finishes the registration `options` started. The verification it took
/// is a second factor presented in this session.
#[utoipa::path(post, path = "/api/v1/me/passkeys", tag = "auth", request_body = PasskeyRegistration,
  responses((status = 201, body = PasskeyView)))]
async fn finish_registration(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<PasskeyRegistration>,
) -> ApiResult<(StatusCode, Json<PasskeyView>)> {
  let user = auth.user()?;
  let name = required("name", &body.name, 80)?;
  let response = serde_json::from_value::<RegistrationRelaxed>(body.credential)
    .map_err(refused)?
    .0;
  let saved = sqlx::query_scalar!(
    "DELETE FROM passkey_ceremonies WHERE id = $1 AND kind = 'register' AND user_id = $2 AND expires_at > now()
     RETURNING state",
    body.ceremony_id,
    user,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::BadRequest("the registration expired; start again".to_owned()))?;
  let mut tx = state.db.begin().await?;
  let server = RegistrationServerState::<16>::decode(&saved).map_err(internal)?;
  let party = Party::of(&state)?;
  let registered = server
    .verify(&party.id, &response, &party.registration())
    .map_err(refused)?;
  if registered.user_id().as_ref() != user.as_bytes() {
    return Err(refused("it was made for another account"));
  }
  let credential_id = registered.id();
  let view = sqlx::query_as!(
    PasskeyView,
    "INSERT INTO passkeys (user_id, name, credential_id, transports, static_state, dynamic_state)
     VALUES ($1, $2, $3, $4, $5, $6)
     RETURNING id, name, created_at, last_used_at",
    user,
    name,
    credential_id.as_ref(),
    i16::from(registered.transports().encode().map_err(internal)?),
    registered.static_state().encode().map_err(internal)?,
    &registered.dynamic_state().encode().map_err(internal)?[..],
  )
  .fetch_one(&mut *tx)
  .await?;
  if let Actor::User { session_id, .. } = auth.0 {
    sqlx::query!("UPDATE sessions SET second_factor = true WHERE id = $1", session_id)
      .execute(&mut *tx)
      .await?;
  }
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user),
    person(user, "session", &client),
    "auth.passkey_added",
    view.id,
    json!({ "name": view.name }),
  )
  .await?;
  tx.commit().await?;
  Ok((StatusCode::CREATED, Json(view)))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PasskeyRename {
  pub name: String,
}

/// Rename a passkey.
#[utoipa::path(patch, path = "/api/v1/me/passkeys/{id}", tag = "auth", params(("id" = Uuid, Path)),
  request_body = PasskeyRename, responses((status = 200, body = PasskeyView)))]
async fn rename_passkey(
  State(state): State<AppState>,
  auth: Auth,
  Path(id): Path<Uuid>,
  Json(body): Json<PasskeyRename>,
) -> ApiResult<Json<PasskeyView>> {
  let user = auth.user()?;
  let name = required("name", &body.name, 80)?;
  sqlx::query_as!(
    PasskeyView,
    "UPDATE passkeys SET name = $3 WHERE id = $1 AND user_id = $2 RETURNING id, name, created_at, last_used_at",
    id,
    user,
    name,
  )
  .fetch_optional(&state.db)
  .await?
  .map(Json)
  .ok_or(ApiError::NotFound("passkey"))
}

/// Start proving it is you with a passkey.
///
/// For removing a second factor: answers the options for
/// `navigator.credentials.get` naming the account's passkeys, each asked
/// to verify its user. The answer goes with the removal as `credential`,
/// with `ceremonyId`.
#[utoipa::path(post, path = "/api/v1/me/passkeys/verify/options", tag = "auth",
  responses((status = 200, body = PasskeyCeremony)))]
async fn verify_options(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<PasskeyCeremony>> {
  let user = auth.user()?;
  let held = sqlx::query!(
    "SELECT credential_id, transports FROM passkeys WHERE user_id = $1",
    user
  )
  .fetch_all(&state.db)
  .await?;
  let mut allowed = AllowedCredentials::with_capacity(held.len());
  for key in held {
    allowed.push(AllowedCredential::from(PublicKeyCredentialDescriptor {
      id: CredentialId::<Vec<u8>>::decode(key.credential_id).map_err(internal)?,
      transports: AuthTransports::decode(u8::try_from(key.transports).map_err(internal)?).map_err(internal)?,
    }));
  }
  let party = Party::of(&state)?;
  let mut options = NonDiscoverableCredentialRequestOptions::second_factor(&party.id, allowed)
    .map_err(|_| ApiError::Conflict("this account has no passkey; use a code".to_owned()))?;
  options.options().user_verification = UserVerificationRequirement::Required;
  let (server, client) = options.start_ceremony().map_err(internal)?;
  let ceremony = sqlx::query_scalar!(
    "INSERT INTO passkey_ceremonies (kind, user_id, state, expires_at)
     VALUES ('verify', $1, $2, now() + make_interval(secs => $3)) RETURNING id",
    user,
    server.encode().map_err(internal)?,
    f64::from(CEREMONY_SECONDS),
  )
  .fetch_one(&state.db)
  .await?;
  Ok(Json(PasskeyCeremony {
    ceremony_id: Some(ceremony),
    options: serde_json::to_value(&client).map_err(internal)?,
  }))
}

/// Checks `credential`, the answer to verification `ceremony` that
/// [`verify_options`] started for `user`: one of their passkeys, verifying
/// them. The ceremony is spent first, whatever the answer.
pub(crate) async fn verified(
  state: &AppState,
  conn: &mut PgConnection,
  user: Uuid,
  ceremony: Uuid,
  credential: Value,
) -> ApiResult<()> {
  let saved = sqlx::query_scalar!(
    "DELETE FROM passkey_ceremonies WHERE id = $1 AND kind = 'verify' AND user_id = $2 AND expires_at > now()
     RETURNING state",
    ceremony,
    user,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(|| ApiError::BadRequest("the passkey check expired; start again".to_owned()))?;
  let response = serde_json::from_value::<NonDiscoverableAuthenticationRelaxed16>(credential)
    .map_err(refused)?
    .0;
  let server = NonDiscoverableAuthenticationServerState::decode(&saved).map_err(internal)?;
  let key = stored(&mut *conn, response.raw_id().as_ref()).await?;
  if key.user_id != user {
    return Err(refused("it is another account's"));
  }
  let party = Party::of(state)?;
  key
    .check(&mut *conn, |credential| {
      server
        .verify(&party.id, &response, credential, &party.authentication())
        .map_err(refused)
    })
    .await
}

/// Remove a passkey.
///
/// Takes the same proof turning off an authenticator app does: a current
/// code, a recovery code, or one of your passkeys verifying you. The last
/// second factor of an account in an organization that requires one stays.
#[utoipa::path(delete, path = "/api/v1/me/passkeys/{id}", tag = "auth", params(("id" = Uuid, Path)),
  request_body = crate::api::mfa::FactorProof,
  responses((status = 204), (status = 409, description = "It is the last second factor an organization requires")))]
async fn remove_passkey(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
  Json(proof): Json<crate::api::mfa::FactorProof>,
) -> ApiResult<StatusCode> {
  let user = auth.user()?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", user)
    .fetch_one(&mut *tx)
    .await?;
  crate::api::mfa::prove(&mut tx, &state, user, proof).await?;
  let name = sqlx::query_scalar!(
    "DELETE FROM passkeys WHERE id = $1 AND user_id = $2 RETURNING name",
    id,
    user
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::NotFound("passkey"))?;
  if !crate::api::mfa::factor_left(&mut tx, user).await? {
    crate::api::mfa::refuse_if_required(&mut tx, user).await?;
    crate::api::mfa::forget_factor(&mut tx, user).await?;
  }
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user),
    person(user, "session", &client),
    "auth.passkey_removed",
    id,
    json!({ "name": name }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// Keeps a sign-in's state under the hash of `token`.
async fn park(
  conn: &mut PgConnection,
  kind: &str,
  user: Option<Uuid>,
  token: &str,
  state: Vec<u8>,
) -> sqlx::Result<()> {
  sqlx::query!(
    "INSERT INTO passkey_ceremonies (kind, user_id, token_hash, state, expires_at)
     VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5))
     ON CONFLICT (token_hash) DO UPDATE SET kind = EXCLUDED.kind, user_id = EXCLUDED.user_id,
       state = EXCLUDED.state, expires_at = EXCLUDED.expires_at",
    kind,
    user,
    hash_token(token),
    state,
    f64::from(CEREMONY_SECONDS),
  )
  .execute(conn)
  .await?;
  Ok(())
}

/// Takes the state kept under `token`, once, committed before anything
/// checks the answer it is for.
async fn take(db: &sqlx::PgPool, kind: &str, token: &str) -> ApiResult<(Option<Uuid>, Vec<u8>)> {
  let row = sqlx::query!(
    "DELETE FROM passkey_ceremonies WHERE token_hash = $1 AND kind = $2 AND expires_at > now() RETURNING user_id, state",
    hash_token(token),
    kind,
  )
  .fetch_optional(db)
  .await?
  .ok_or_else(|| ApiError::BadRequest("the sign-in expired; start again".to_owned()))?;
  Ok((row.user_id, row.state))
}

/// Start signing in with a passkey.
///
/// Answers the options for `navigator.credentials.get`, asking for any
/// passkey this site holds, so no address is needed.
#[utoipa::path(post, path = "/api/v1/auth/passkey/options", tag = "auth", responses((status = 200, body = PasskeyCeremony)))]
async fn sign_in_options(
  State(state): State<AppState>,
  jar: CookieJar,
) -> ApiResult<(CookieJar, Json<PasskeyCeremony>)> {
  let party = Party::of(&state)?;
  let (server, client) = DiscoverableCredentialRequestOptions::passkey(&party.id)
    .start_ceremony()
    .map_err(internal)?;
  let sealed = state
    .crypto
    .seal_json(
      Purpose::PasskeySignIn,
      &SealedSignIn {
        rp: party.id.as_ref().to_owned(),
        expires_at: Utc::now() + chrono::Duration::seconds(i64::from(CEREMONY_SECONDS)),
        state: URL_SAFE_NO_PAD.encode(server.encode().map_err(internal)?),
      },
    )
    .map_err(internal)?;
  let cookie = Cookie::build((SIGN_IN_COOKIE, URL_SAFE_NO_PAD.encode(sealed)))
    .http_only(true)
    .secure(state.config.cookie_secure())
    .same_site(SameSite::Strict)
    .path(COOKIE_PATH)
    .max_age(time::Duration::seconds(i64::from(CEREMONY_SECONDS)))
    .build();
  Ok((
    jar.add(cookie),
    Json(PasskeyCeremony {
      ceremony_id: None,
      options: serde_json::to_value(&client).map_err(internal)?,
    }),
  ))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PasskeyAssertion {
  /// The `PublicKeyCredential` `get` answered, as its `toJSON()`.
  pub credential: Value,
}

/// Sign in with a passkey.
///
/// Finishes the sign-in `options` started. The session holds a second
/// factor. An address an organization closes to everything but its
/// identity provider is refused, as with a password.
#[utoipa::path(post, path = "/api/v1/auth/passkey", tag = "auth", request_body = PasskeyAssertion,
  responses((status = 200, body = crate::api::auth::Me), (status = 403, description = "The address must sign in with SSO")))]
async fn sign_in(
  State(state): State<AppState>,
  client: Client,
  agent: Option<TypedHeader<UserAgent>>,
  jar: CookieJar,
  Json(body): Json<PasskeyAssertion>,
) -> ApiResult<(CookieJar, Json<crate::api::auth::Me>)> {
  crate::api::auth::attempt(
    &state,
    &format!("passkey:{}", limiter::address(client.ip)),
    "too many attempts, try again in a few minutes",
  )
  .await?;
  let expired = || ApiError::BadRequest("the sign-in expired; start again".to_owned());
  let sealed = jar
    .get(SIGN_IN_COOKIE)
    .and_then(|cookie| URL_SAFE_NO_PAD.decode(cookie.value()).ok())
    .ok_or_else(expired)?;
  let response = serde_json::from_value::<DiscoverableAuthenticationRelaxed16>(body.credential)
    .map_err(refused)?
    .0;
  let party = Party::of(&state)?;
  // Sealed under a key this server does not hold, altered, for another
  // site or past its time: the same answer as a sign-in that ran out.
  let opened: SealedSignIn = state
    .crypto
    .open_json(Purpose::PasskeySignIn, &sealed)
    .map_err(|_| expired())?;
  if opened.rp != party.id.as_ref() || opened.expires_at <= Utc::now() {
    return Err(expired());
  }
  let server = URL_SAFE_NO_PAD
    .decode(&opened.state)
    .ok()
    .and_then(|saved| DiscoverableAuthenticationServerState::decode(&saved).ok())
    .ok_or_else(expired)?;
  // A passkey this site never registered spends nothing: whoever presents
  // one cannot use up a sign-in someone else started.
  let raw_id = response.raw_id();
  let known = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM passkeys WHERE credential_id = $1) AS "known!""#,
    raw_id.as_ref(),
  )
  .fetch_one(&state.db)
  .await?;
  if !known {
    return Err(refused("this site holds no such passkey"));
  }
  let challenge = server.sent_challenge().0.to_be_bytes();
  let spent = sqlx::query!(
    "INSERT INTO passkey_sign_ins_spent (challenge, expires_at) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    challenge.as_slice(),
    opened.expires_at,
  )
  .execute(&state.db)
  .await?;
  if spent.rows_affected() == 0 {
    return Err(expired());
  }
  let mut tx = state.db.begin().await?;
  let key = stored(&mut tx, response.raw_id().as_ref()).await?;
  if response.response().user_handle().as_ref() != key.user_id.as_bytes() {
    return Err(refused("it names another account"));
  }
  key
    .check(&mut tx, |credential| {
      server
        .verify(&party.id, &response, credential, &party.authentication())
        .map_err(refused)
    })
    .await?;
  tx.commit().await?;
  let user = key.user_id;
  let email = sqlx::query_scalar!(r#"SELECT email::text AS "email!" FROM users WHERE id = $1"#, user)
    .fetch_one(&state.db)
    .await?;
  crate::api::sso::refuse_if_sso_required(&state, Some(user), &email).await?;
  audit::write(
    &state.db,
    Scope::MemberOrgs(user),
    person(user, "passkey", &client),
    "auth.login",
    user,
    json!({ "email": email }),
  )
  .await?;
  let session = start_session(
    &state,
    user,
    agent.map(|TypedHeader(a)| a.to_string()),
    ClientIp(client.ip),
    SessionMethod::Passkey,
    None,
    true,
  )
  .await?;
  let jar = jar
    .remove(Cookie::build(SIGN_IN_COOKIE).path(COOKIE_PATH))
    .add(session_cookie(&state, session));
  Ok((jar, Json(load_me(&state, user, client.ip).await?)))
}

/// Start answering a sign-in's challenge with a passkey.
///
/// For a password sign-in that owes a second factor: answers the options
/// for `navigator.credentials.get` naming the account's passkeys.
#[utoipa::path(post, path = "/api/v1/auth/mfa/passkey/options", tag = "auth", responses((status = 200, body = PasskeyCeremony)))]
async fn second_factor_options(State(state): State<AppState>, jar: CookieJar) -> ApiResult<Json<PasskeyCeremony>> {
  let expired = || ApiError::BadRequest("the sign-in expired; start again".to_owned());
  let token = jar.get(CHALLENGE_COOKIE).ok_or_else(expired)?.value().to_owned();
  let user = sqlx::query_scalar!(
    "SELECT user_id FROM mfa_challenges WHERE token_hash = $1 AND expires_at > now()",
    hash_token(&token)
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or_else(expired)?;
  let held = sqlx::query!(
    "SELECT credential_id, transports FROM passkeys WHERE user_id = $1",
    user
  )
  .fetch_all(&state.db)
  .await?;
  let mut allowed = AllowedCredentials::with_capacity(held.len());
  for key in held {
    allowed.push(AllowedCredential::from(PublicKeyCredentialDescriptor {
      id: CredentialId::<Vec<u8>>::decode(key.credential_id).map_err(internal)?,
      transports: AuthTransports::decode(u8::try_from(key.transports).map_err(internal)?).map_err(internal)?,
    }));
  }
  let party = Party::of(&state)?;
  let mut options = NonDiscoverableCredentialRequestOptions::second_factor(&party.id, allowed)
    .map_err(|_| ApiError::Conflict("this account has no passkey; use a code".to_owned()))?;
  // Every passkey here was made to verify its user; asking for it keeps a
  // stolen authenticator without its PIN from answering.
  options.options().user_verification = UserVerificationRequirement::Required;
  let (server, client) = options.start_ceremony().map_err(internal)?;
  let mut conn = state.db.acquire().await?;
  park(
    &mut conn,
    "second_factor",
    Some(user),
    &token,
    server.encode().map_err(internal)?,
  )
  .await?;
  Ok(Json(PasskeyCeremony {
    ceremony_id: None,
    options: serde_json::to_value(&client).map_err(internal)?,
  }))
}

/// Answer a sign-in's challenge with a passkey.
///
/// Starts the session, holding a second factor.
#[utoipa::path(post, path = "/api/v1/auth/mfa/passkey", tag = "auth", request_body = PasskeyAssertion,
  responses((status = 200, body = crate::api::mfa::MfaPassed)))]
async fn second_factor(
  State(state): State<AppState>,
  ip: ClientIp,
  agent: Option<TypedHeader<UserAgent>>,
  jar: CookieJar,
  Json(body): Json<PasskeyAssertion>,
) -> ApiResult<(CookieJar, Json<crate::api::mfa::MfaPassed>)> {
  crate::api::auth::attempt(
    &state,
    &format!("mfa:{}", limiter::address(ip.0)),
    "too many attempts, try again in a few minutes",
  )
  .await?;
  let expired = || ApiError::BadRequest("the sign-in expired; start again".to_owned());
  let token = jar.get(CHALLENGE_COOKIE).ok_or_else(expired)?.value().to_owned();
  let response = serde_json::from_value::<NonDiscoverableAuthenticationRelaxed16>(body.credential)
    .map_err(refused)?
    .0;
  let (user, saved) = take(&state.db, "second_factor", &token).await?;
  let mut tx = state.db.begin().await?;
  let user = user.ok_or_else(expired)?;
  let server = NonDiscoverableAuthenticationServerState::decode(&saved).map_err(internal)?;
  let key = stored(&mut tx, response.raw_id().as_ref()).await?;
  if key.user_id != user {
    return Err(refused("it is another account's"));
  }
  let party = Party::of(&state)?;
  key
    .check(&mut tx, |credential| {
      server
        .verify(&party.id, &response, credential, &party.authentication())
        .map_err(refused)
    })
    .await?;
  let challenge = sqlx::query!(
    "DELETE FROM mfa_challenges WHERE token_hash = $1 AND user_id = $2 AND expires_at > now() RETURNING method, redirect",
    hash_token(&token),
    user,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or_else(expired)?;
  tx.commit().await?;
  let method = if challenge.method == "oauth" {
    SessionMethod::OAuth
  } else {
    SessionMethod::Password
  };
  let session = start_session(
    &state,
    user,
    agent.map(|TypedHeader(a)| a.to_string()),
    ip,
    method,
    None,
    true,
  )
  .await?;
  let jar = jar
    .remove(Cookie::build(CHALLENGE_COOKIE).path(COOKIE_PATH))
    .add(session_cookie(&state, session));
  Ok((
    jar,
    Json(crate::api::mfa::MfaPassed {
      redirect: challenge.redirect,
    }),
  ))
}
