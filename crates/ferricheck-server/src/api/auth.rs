use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum_extra::TypedHeader;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::headers::UserAgent;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::audit::{self, Scope};
use crate::api::mfa;
use crate::api::orgs::{OrgSummary, create_org};
use crate::api::types::non_empty;
use crate::auth::{Auth, Client, ClientIp, SESSION_COOKIE, SessionMethod};
use crate::config::SESSION_TTL;
use crate::crypto::{burn_password_check, hash_password, hash_token, new_token, verify_password};
use crate::error::{ApiError, ApiResult};
use crate::limiter::{self, Quota};
use crate::mail::Mail;
use crate::state::AppState;

const MIN_PASSWORD: usize = 10;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(signup))
    .routes(routes!(login))
    .routes(routes!(logout))
    .routes(routes!(me, update_me))
    .routes(routes!(change_password))
    .routes(routes!(verify_email))
    .routes(routes!(resend_verification))
    .routes(routes!(forgot_password))
    .routes(routes!(reset_password))
    .routes(routes!(list_sessions))
    .routes(routes!(revoke_session))
    .routes(routes!(accept_invitation))
    .routes(routes!(look_up_invitation))
    .routes(routes!(whoami))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmI {
  /// `user`, `api_key`, or `agent` for an OAuth token (an MCP client's, or
  /// the CLI's).
  pub kind: &'static str,
  /// For a person or an agent: who.
  pub user: Option<WhoAmIUser>,
  /// For an agent: its client's registered name.
  pub client: Option<String>,
  /// For an API key or agent: the organization it acts in.
  pub org: Option<String>,
  pub role: Option<String>,
  /// For an API key or agent: every scope it holds.
  pub scopes: Option<Vec<crate::scopes::Scope>>,
  /// For an API key or agent: the projects it reaches and its role in
  /// each; `null` when it reaches every one as an admin.
  pub projects: Option<Vec<crate::api::projects::ProjectGrant>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmIUser {
  pub name: String,
  pub email: String,
}

/// Who the credentials belong to; lets a tool holding only an API key or an
/// agent's token find its organization and what it may do there.
#[utoipa::path(get, path = "/api/v1/whoami", tag = "auth", responses((status = 200, body = WhoAmI)))]
async fn whoami(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<WhoAmI>> {
  let slug = |org_id: Uuid| {
    let db = state.db.clone();
    async move {
      sqlx::query_scalar!("SELECT slug FROM organizations WHERE id = $1", org_id)
        .fetch_one(&db)
        .await
    }
  };
  let person = |user_id: Uuid| {
    let db = state.db.clone();
    async move {
      sqlx::query_as!(
        WhoAmIUser,
        r#"SELECT name, email::text AS "email!" FROM users WHERE id = $1"#,
        user_id
      )
      .fetch_one(&db)
      .await
    }
  };
  Ok(Json(match auth.0 {
    crate::auth::Actor::User { user_id, .. } => WhoAmI {
      kind: "user",
      user: Some(person(user_id).await?),
      client: None,
      org: None,
      role: None,
      scopes: None,
      projects: None,
    },
    crate::auth::Actor::ApiKey {
      org_id,
      role,
      scopes,
      reach,
      ..
    } => WhoAmI {
      kind: "api_key",
      user: None,
      client: None,
      org: Some(slug(org_id).await?),
      role: Some(role.as_str().to_owned()),
      scopes: Some(scopes.list()),
      projects: grants(&reach),
    },
    crate::auth::Actor::Agent {
      org_id,
      user_id,
      role,
      scopes,
      reach,
      client,
      ..
    } => WhoAmI {
      kind: "agent",
      user: Some(person(user_id).await?),
      client: Some(client),
      org: Some(slug(org_id).await?),
      role: Some(role.as_str().to_owned()),
      scopes: Some(scopes.list()),
      projects: grants(&reach),
    },
  }))
}

fn grants(reach: &crate::access::Reach) -> Option<Vec<crate::api::projects::ProjectGrant>> {
  match reach {
    crate::access::Reach::Every(_) => None,
    crate::access::Reach::Only { ids, roles } => Some(
      ids
        .iter()
        .zip(roles)
        .map(|(project_id, role)| crate::api::projects::ProjectGrant {
          project_id: *project_id,
          role: *role,
        })
        .collect(),
    ),
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct User {
  pub id: Uuid,
  pub name: String,
  pub email: String,
  pub email_verified: bool,
  pub is_staff: bool,
  /// False for an account made through an identity provider that has not
  /// set a password yet.
  pub has_password: bool,
  /// Identity providers linked to the account.
  pub providers: Vec<String>,
  pub preferences: Preferences,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Preferences {
  /// Receives the weekly digest email.
  pub weekly_digest: bool,
  pub theme: Theme,
}

/// The web app's colour theme; `system` follows the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
  System,
  Light,
  Dark,
}

impl Theme {
  fn as_str(self) -> &'static str {
    match self {
      Theme::System => "system",
      Theme::Light => "light",
      Theme::Dark => "dark",
    }
  }

  fn parse(value: &str) -> Self {
    match value {
      "light" => Theme::Light,
      "dark" => Theme::Dark,
      _ => Theme::System,
    }
  }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Me {
  pub user: User,
  pub organizations: Vec<OrgSummary>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignupRequest {
  pub name: String,
  pub email: String,
  pub password: String,
  /// Creates this organization with the new user as its owner.
  pub organization: Option<String>,
  /// Joins through an invitation instead.
  pub invitation: Option<String>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct LoginRequest {
  pub email: String,
  pub password: String,
}

pub(crate) fn session_cookie(state: &AppState, token: String) -> Cookie<'static> {
  Cookie::build((SESSION_COOKIE, token))
    .http_only(true)
    .secure(state.config.cookie_secure())
    .same_site(SameSite::Lax)
    .path("/")
    .max_age(time_duration(SESSION_TTL))
    .build()
}

fn time_duration(duration: std::time::Duration) -> time::Duration {
  time::Duration::seconds(i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
}

/// The person an account event is about, as the audit log names them.
pub(crate) const fn person<'a>(user: Uuid, method: &'static str, client: &'a Client) -> audit::Actor<'a> {
  audit::Actor {
    user: Some(user),
    key: None,
    method,
    client: Some(client),
  }
}

/// Counts an attempt at an abuse-prone route against `key`, shared by every
/// replica; refused once the key has spent its attempts for fifteen minutes.
pub(crate) async fn attempt(state: &AppState, key: &str, refusal: &'static str) -> ApiResult<()> {
  let quota = Quota {
    name: "auth",
    limit: state.config.auth_attempts,
    window: std::time::Duration::from_mins(15),
  };
  if limiter::take(&state.db, &[(key.to_owned(), quota)]).await?.allowed {
    Ok(())
  } else {
    Err(ApiError::TooMany(refusal))
  }
}

fn check_password(password: &str) -> ApiResult<()> {
  if password.chars().count() < MIN_PASSWORD {
    return Err(ApiError::Unprocessable(format!(
      "passwords need at least {MIN_PASSWORD} characters"
    )));
  }
  if password.len() > 1024 {
    return Err(ApiError::Unprocessable("that password is too long".to_owned()));
  }
  Ok(())
}

fn normalize_email(email: &str) -> ApiResult<String> {
  let email = email.trim().to_lowercase();
  email
    .parse::<lettre::Address>()
    .map_err(|_| ApiError::Unprocessable("that is not an email address".to_owned()))?;
  Ok(email)
}

async fn hash_blocking(password: String) -> ApiResult<String> {
  Ok(
    tokio::task::spawn_blocking(move || hash_password(&password))
      .await
      .map_err(anyhow::Error::from)??,
  )
}

pub(crate) async fn start_session(
  state: &AppState,
  user_id: Uuid,
  user_agent: Option<String>,
  ip: ClientIp,
  method: SessionMethod,
  sso_org: Option<Uuid>,
) -> ApiResult<String> {
  let token = new_token("fcs");
  sqlx::query!(
    r#"INSERT INTO sessions (user_id, token_hash, user_agent, ip, expires_at, method, sso_org_id)
       VALUES ($1, $2, $3, $4::text::inet, now() + make_interval(secs => $5), $6, $7)"#,
    user_id,
    hash_token(&token),
    user_agent,
    ip.0.map(|ip| ip.to_string()),
    SESSION_TTL.as_secs_f64(),
    method.as_str(),
    sso_org,
  )
  .execute(&state.db)
  .await?;
  Ok(token)
}

#[utoipa::path(post, path = "/api/v1/auth/signup", tag = "auth", request_body = SignupRequest,
  responses((status = 201, body = Me), (status = 409, description = "Email taken")))]
async fn signup(
  State(state): State<AppState>,
  client: Client,
  agent: Option<TypedHeader<UserAgent>>,
  jar: CookieJar,
  Json(body): Json<SignupRequest>,
) -> ApiResult<(StatusCode, CookieJar, Json<Me>)> {
  attempt(
    &state,
    &format!("signup:{:?}", client.ip),
    "too many attempts, try again later",
  )
  .await?;
  let name = non_empty("name", &body.name, 100)?;
  let email = normalize_email(&body.email)?;
  check_password(&body.password)?;
  crate::api::sso::refuse_if_sso_required(&state, None, &email).await?;

  let invitation = match &body.invitation {
    Some(token) => Some(
      sqlx::query!(
        "SELECT id, org_id, email::text AS \"email!\", role FROM invitations
         WHERE token_hash = $1 AND accepted_at IS NULL AND expires_at > now()",
        hash_token(token),
      )
      .fetch_optional(&state.db)
      .await?
      .ok_or(ApiError::BadRequest("that invitation is invalid or expired".to_owned()))?,
    ),
    None => None,
  };
  let first_user = !sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "exists!""#)
    .fetch_one(&state.db)
    .await?;
  if invitation.is_none() && !first_user && state.config.signup == crate::config::Signup::Invite {
    return Err(ApiError::Forbidden("signup is by invitation only"));
  }
  let password_hash = hash_blocking(body.password).await?;

  let mut tx = state.db.begin().await?;
  // An invited address is verified by the invitation having reached it.
  let verified = invitation.as_ref().is_some_and(|inv| inv.email == email);
  let user_id = sqlx::query_scalar!(
    r#"INSERT INTO users (email, name, password_hash, email_verified_at, is_staff)
       VALUES ($1, $2, $3, CASE WHEN $4 THEN now() END, $5) RETURNING id"#,
    email,
    name,
    password_hash,
    verified,
    first_user,
  )
  .fetch_one(&mut *tx)
  .await?;
  if let Some(invitation) = &invitation {
    crate::api::orgs::join(
      &mut tx,
      invitation.org_id,
      user_id,
      &invitation.role,
      Some(invitation.id),
    )
    .await?;
    sqlx::query!(
      "UPDATE invitations SET accepted_at = now() WHERE id = $1",
      invitation.id
    )
    .execute(&mut *tx)
    .await?;
  }
  if let Some(invitation) = &invitation {
    audit::write(
      &mut *tx,
      Scope::Org(invitation.org_id),
      person(user_id, "password", &client),
      "member.joined",
      user_id,
      json!({ "email": email, "role": invitation.role, "signup": true }),
    )
    .await?;
  }
  if let Some(org_name) = &body.organization {
    let org = create_org(&mut tx, user_id, org_name, None).await?;
    audit::write(
      &mut *tx,
      Scope::Org(org.id),
      person(user_id, "password", &client),
      "organization.created",
      &org.slug,
      json!({ "name": org.name }),
    )
    .await?;
  }
  tx.commit().await?;

  if !verified {
    send_verification(&state, user_id, &email).await?;
  }
  let token = start_session(
    &state,
    user_id,
    agent.map(|TypedHeader(a)| a.to_string()),
    ClientIp(client.ip),
    SessionMethod::Password,
    None,
  )
  .await?;
  let me = load_me(&state, user_id).await?;
  Ok((StatusCode::CREATED, jar.add(session_cookie(&state, token)), Json(me)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MfaChallenge {
  /// The password was right; answer `POST /api/v1/auth/mfa` with a code to
  /// finish signing in.
  pub mfa_required: bool,
}

/// Signs in, or, for an account with a second factor, leaves a challenge
/// to answer and starts no session yet.
#[utoipa::path(post, path = "/api/v1/auth/login", tag = "auth", request_body = LoginRequest,
  responses((status = 200, body = Me), (status = 202, body = MfaChallenge),
    (status = 401, description = "Wrong email or password"),
    (status = 403, description = "The address must sign in with SSO")))]
async fn login(
  State(state): State<AppState>,
  client: Client,
  agent: Option<TypedHeader<UserAgent>>,
  jar: CookieJar,
  Json(body): Json<LoginRequest>,
) -> ApiResult<Response> {
  let email = body.email.trim().to_lowercase();
  let key = format!("login:{:?}:{email}", client.ip);
  attempt(&state, &key, "too many attempts, try again in a few minutes").await?;
  let row = sqlx::query!("SELECT id, password_hash FROM users WHERE email = $1", email)
    .fetch_optional(&state.db)
    .await?;
  let account = row.as_ref().map(|row| row.id);
  let password = body.password;
  let verified = tokio::task::spawn_blocking(move || match row {
    Some(row)
      if row
        .password_hash
        .as_deref()
        .is_some_and(|hash| verify_password(&password, hash)) =>
    {
      Some(row.id)
    },
    Some(_) => None,
    None => {
      burn_password_check(&password);
      None
    },
  })
  .await
  .map_err(anyhow::Error::from)?;
  let Some(user_id) = verified else {
    // A wrong password for a real account is worth its organizations
    // knowing about; an unknown address belongs to no one.
    if let Some(user) = account {
      audit::write(
        &state.db,
        Scope::MemberOrgs(user),
        person(user, "password", &client),
        "auth.login_failed",
        user,
        json!({ "email": email }),
      )
      .await?;
    }
    return Err(ApiError::Unauthenticated);
  };
  limiter::forget(&state.db, &key).await?;
  crate::api::sso::refuse_if_sso_required(&state, Some(user_id), &email).await?;
  if mfa::enrolled(&state, user_id).await? {
    let challenge = mfa::challenge(&state, user_id, SessionMethod::Password, "/").await?;
    return Ok(
      (
        StatusCode::ACCEPTED,
        jar.add(challenge),
        Json(MfaChallenge { mfa_required: true }),
      )
        .into_response(),
    );
  }
  audit::write(
    &state.db,
    Scope::MemberOrgs(user_id),
    person(user_id, "password", &client),
    "auth.login",
    user_id,
    json!({ "email": email }),
  )
  .await?;
  let token = start_session(
    &state,
    user_id,
    agent.map(|TypedHeader(a)| a.to_string()),
    ClientIp(client.ip),
    SessionMethod::Password,
    None,
  )
  .await?;
  Ok(
    (
      jar.add(session_cookie(&state, token)),
      Json(load_me(&state, user_id).await?),
    )
      .into_response(),
  )
}

#[utoipa::path(post, path = "/api/v1/auth/logout", tag = "auth", responses((status = 204)))]
async fn logout(State(state): State<AppState>, client: Client, jar: CookieJar) -> ApiResult<(StatusCode, CookieJar)> {
  if let Some(cookie) = jar.get(SESSION_COOKIE) {
    let mut tx = state.db.begin().await?;
    let ended = sqlx::query_scalar!(
      "DELETE FROM sessions WHERE token_hash = $1 RETURNING user_id",
      hash_token(cookie.value())
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(user) = ended {
      audit::write(
        &mut *tx,
        Scope::MemberOrgs(user),
        person(user, "session", &client),
        "auth.logout",
        user,
        json!({}),
      )
      .await?;
    }
    tx.commit().await?;
  }
  Ok((
    StatusCode::NO_CONTENT,
    jar.remove(Cookie::build(SESSION_COOKIE).path("/")),
  ))
}

pub async fn load_me(state: &AppState, user_id: Uuid) -> ApiResult<Me> {
  let user = sqlx::query!(
    r#"SELECT id, name, email::text AS "email!", email_verified_at IS NOT NULL AS "verified!", is_staff,
              password_hash IS NOT NULL AS "has_password!", weekly_digest, theme,
              coalesce((SELECT array_agg(provider ORDER BY provider) FROM identities WHERE user_id = users.id), '{}') AS "providers!"
       FROM users WHERE id = $1"#,
    user_id
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::Unauthenticated)?;
  let organizations = sqlx::query_as!(
    OrgSummary,
    r#"SELECT o.id, o.slug, o.name, o.plan, m.role FROM memberships m JOIN organizations o ON o.id = m.org_id
       WHERE m.user_id = $1 AND o.deletion_requested_at IS NULL AND m.suspended_at IS NULL ORDER BY o.name"#,
    user_id,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Me {
    user: User {
      id: user.id,
      name: user.name,
      email: user.email,
      email_verified: user.verified,
      is_staff: user.is_staff,
      has_password: user.has_password,
      providers: user.providers,
      preferences: Preferences {
        weekly_digest: user.weekly_digest,
        theme: Theme::parse(&user.theme),
      },
    },
    organizations,
  })
}

#[utoipa::path(get, path = "/api/v1/me", tag = "auth", responses((status = 200, body = Me)))]
async fn me(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Me>> {
  Ok(Json(load_me(&state, auth.user()?).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMe {
  pub name: Option<String>,
  pub weekly_digest: Option<bool>,
  pub theme: Option<Theme>,
}

#[utoipa::path(patch, path = "/api/v1/me", tag = "auth", request_body = UpdateMe, responses((status = 200, body = Me)))]
async fn update_me(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<UpdateMe>,
) -> ApiResult<Json<Me>> {
  let user_id = auth.user()?;
  let name = body.name.map(|name| non_empty("name", &name, 100)).transpose()?;
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT name, weekly_digest, theme FROM users WHERE id = $1 FOR UPDATE",
    user_id
  )
  .fetch_one(&mut *tx)
  .await?;
  let after = sqlx::query!(
    "UPDATE users SET name = coalesce($2, name), weekly_digest = coalesce($3, weekly_digest), theme = coalesce($4, theme)
     WHERE id = $1
     RETURNING name, weekly_digest, theme",
    user_id,
    name,
    body.weekly_digest,
    body.theme.map(Theme::as_str),
  )
  .fetch_one(&mut *tx)
  .await?;
  let changes = audit::diff(
    &json!({ "name": before.name, "weeklyDigest": before.weekly_digest, "theme": before.theme }),
    &json!({ "name": after.name, "weeklyDigest": after.weekly_digest, "theme": after.theme }),
  );
  if changes.as_object().is_some_and(|changes| !changes.is_empty()) {
    audit::write(
      &mut *tx,
      Scope::MemberOrgs(user_id),
      person(user_id, "session", &client),
      "user.updated",
      user_id,
      json!({ "changes": changes }),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(Json(load_me(&state, user_id).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangePassword {
  /// Not needed when the account has no password yet.
  #[serde(default)]
  pub current_password: String,
  pub new_password: String,
}

/// Signs out every other session.
#[utoipa::path(post, path = "/api/v1/me/password", tag = "auth", request_body = ChangePassword, responses((status = 204)))]
async fn change_password(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<ChangePassword>,
) -> ApiResult<StatusCode> {
  let user_id = auth.user()?;
  check_password(&body.new_password)?;
  let current = sqlx::query_scalar!("SELECT password_hash FROM users WHERE id = $1", user_id)
    .fetch_one(&state.db)
    .await?;
  let given = body.current_password;
  // An account made through a provider sets its first password without one.
  let ok = tokio::task::spawn_blocking(move || current.as_deref().is_none_or(|hash| verify_password(&given, hash)))
    .await
    .map_err(anyhow::Error::from)?;
  if !ok {
    return Err(ApiError::Forbidden("the current password is wrong"));
  }
  let hash = hash_blocking(body.new_password).await?;
  let mut tx = state.db.begin().await?;
  sqlx::query!("UPDATE users SET password_hash = $2 WHERE id = $1", user_id, hash)
    .execute(&mut *tx)
    .await?;
  if let crate::auth::Actor::User { session_id, .. } = auth.0 {
    sqlx::query!(
      "DELETE FROM sessions WHERE user_id = $1 AND id <> $2",
      user_id,
      session_id
    )
    .execute(&mut *tx)
    .await?;
  }
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user_id),
    person(user_id, "session", &client),
    "auth.password_changed",
    user_id,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

async fn issue_email_token(state: &AppState, user_id: Uuid, purpose: &str, hours: f64) -> ApiResult<String> {
  let token = new_token("fce");
  sqlx::query!(
    "INSERT INTO email_tokens (user_id, purpose, token_hash, expires_at) VALUES ($1, $2, $3, now() + make_interval(hours => $4::float8::int))",
    user_id,
    purpose,
    hash_token(&token),
    hours,
  )
  .execute(&state.db)
  .await?;
  Ok(token)
}

async fn send_verification(state: &AppState, user_id: Uuid, email: &str) -> ApiResult<()> {
  let token = issue_email_token(state, user_id, "verify", 48.0).await?;
  let link = state.config.link(&format!("/verify-email?token={token}"));
  state
    .mailer
    .send(Mail {
      to: email.to_owned(),
      subject: "Confirm your email for ferricheck".to_owned(),
      text: format!("Confirm your email address by opening this link:\n\n{link}\n\nIt expires in 48 hours."),
      html: None,
    })
    .await
    .map_err(ApiError::Internal)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct TokenRequest {
  pub token: String,
}

#[utoipa::path(post, path = "/api/v1/auth/verify-email", tag = "auth", request_body = TokenRequest, responses((status = 204)))]
async fn verify_email(
  State(state): State<AppState>,
  client: Client,
  Json(body): Json<TokenRequest>,
) -> ApiResult<StatusCode> {
  let mut tx = state.db.begin().await?;
  let user = sqlx::query_scalar!(
    "UPDATE email_tokens SET used_at = now()
     WHERE token_hash = $1 AND purpose = 'verify' AND used_at IS NULL AND expires_at > now() RETURNING user_id",
    hash_token(&body.token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::BadRequest("that link is invalid or expired".to_owned()))?;
  sqlx::query!(
    "UPDATE users SET email_verified_at = coalesce(email_verified_at, now()) WHERE id = $1",
    user
  )
  .execute(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user),
    person(user, "session", &client),
    "auth.email_verified",
    user,
    json!({}),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/v1/me/resend-verification", tag = "auth", responses((status = 204)))]
async fn resend_verification(State(state): State<AppState>, auth: Auth) -> ApiResult<StatusCode> {
  let user_id = auth.user()?;
  attempt(&state, &format!("verify:{user_id}"), "too many emails, try again later").await?;
  let row = sqlx::query!(
    r#"SELECT email::text AS "email!", email_verified_at FROM users WHERE id = $1"#,
    user_id
  )
  .fetch_one(&state.db)
  .await?;
  if row.email_verified_at.is_none() {
    send_verification(&state, user_id, &row.email).await?;
  }
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ForgotPassword {
  pub email: String,
}

/// Always answers 204, so it cannot be used to learn which emails have accounts.
#[utoipa::path(post, path = "/api/v1/auth/forgot-password", tag = "auth", request_body = ForgotPassword, responses((status = 204)))]
async fn forgot_password(
  State(state): State<AppState>,
  client: Client,
  Json(body): Json<ForgotPassword>,
) -> ApiResult<StatusCode> {
  let email = body.email.trim().to_lowercase();
  attempt(
    &state,
    &format!("forgot:{:?}", client.ip),
    "too many attempts, try again later",
  )
  .await?;
  if let Some(user) = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", email)
    .fetch_optional(&state.db)
    .await?
  {
    let token = issue_email_token(&state, user, "reset", 1.0).await?;
    audit::write(
      &state.db,
      Scope::MemberOrgs(user),
      person(user, "password", &client),
      "auth.password_reset_requested",
      user,
      json!({ "email": email }),
    )
    .await?;
    let link = state.config.link(&format!("/reset-password?token={token}"));
    state
      .mailer
      .send(Mail {
        to: email,
        subject: "Reset your ferricheck password".to_owned(),
        text: format!("Choose a new password here:\n\n{link}\n\nThe link expires in an hour. If you did not ask for this, ignore it."),
        html: None,
      })
      .await
      .map_err(ApiError::Internal)?;
  }
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ResetPassword {
  pub token: String,
  pub password: String,
}

/// Sets the password, verifies the email (the link reached it), signs out
/// every session and disconnects every agent the account authorized, since
/// a reset may follow a stolen password.
#[utoipa::path(post, path = "/api/v1/auth/reset-password", tag = "auth", request_body = ResetPassword, responses((status = 204)))]
async fn reset_password(
  State(state): State<AppState>,
  client: Client,
  Json(body): Json<ResetPassword>,
) -> ApiResult<StatusCode> {
  check_password(&body.password)?;
  let hash = hash_blocking(body.password).await?;
  let mut tx = state.db.begin().await?;
  let user = sqlx::query_scalar!(
    "UPDATE email_tokens SET used_at = now()
     WHERE token_hash = $1 AND purpose = 'reset' AND used_at IS NULL AND expires_at > now() RETURNING user_id",
    hash_token(&body.token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::BadRequest("that link is invalid or expired".to_owned()))?;
  sqlx::query!(
    "UPDATE users SET password_hash = $2, email_verified_at = coalesce(email_verified_at, now()) WHERE id = $1",
    user,
    hash
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!("DELETE FROM sessions WHERE user_id = $1", user)
    .execute(&mut *tx)
    .await?;
  let disconnected = sqlx::query!(
    "UPDATE oauth_grants SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    user
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user),
    person(user, "password", &client),
    "auth.password_reset",
    user,
    json!({ "agentsDisconnected": disconnected }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
  pub id: Uuid,
  pub user_agent: Option<String>,
  pub ip: Option<String>,
  pub created_at: DateTime<Utc>,
  pub last_seen_at: DateTime<Utc>,
  pub current: bool,
}

#[utoipa::path(get, path = "/api/v1/me/sessions", tag = "auth", responses((status = 200, body = Vec<SessionInfo>)))]
async fn list_sessions(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<SessionInfo>>> {
  let user_id = auth.user()?;
  let current = match auth.0 {
    crate::auth::Actor::User { session_id, .. } => session_id,
    crate::auth::Actor::ApiKey { .. } | crate::auth::Actor::Agent { .. } => Uuid::nil(),
  };
  let sessions = sqlx::query_as!(
    SessionInfo,
    r#"SELECT id, user_agent, host(ip) AS ip, created_at, last_seen_at, id = $2 AS "current!"
       FROM sessions WHERE user_id = $1 AND expires_at > now() ORDER BY last_seen_at DESC"#,
    user_id,
    current,
  )
  .fetch_all(&state.db)
  .await?;
  Ok(Json(sessions))
}

#[utoipa::path(delete, path = "/api/v1/me/sessions/{id}", tag = "auth", params(("id" = Uuid, Path)), responses((status = 204)))]
async fn revoke_session(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
  let user_id = auth.user()?;
  let mut tx = state.db.begin().await?;
  let revoked = sqlx::query!("DELETE FROM sessions WHERE id = $1 AND user_id = $2", id, user_id)
    .execute(&mut *tx)
    .await?;
  if revoked.rows_affected() > 0 {
    audit::write(
      &mut *tx,
      Scope::MemberOrgs(user_id),
      person(user_id, "session", &client),
      "auth.session_revoked",
      id,
      json!({}),
    )
    .await?;
  }
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

/// What an invitation link shows before anyone signs in: only what the
/// token itself proves.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationPreview {
  pub organization: String,
  /// The person who sent it, unless their account has gone since.
  pub inviter: Option<String>,
  pub role: String,
  pub expires_at: DateTime<Utc>,
  /// `pending`, `expired` or `accepted`.
  pub state: &'static str,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct InvitationToken {
  pub token: String,
}

/// Looks an invitation up by the token its link carries, without signing
/// in. A token that names no invitation (mistyped, revoked, or of a
/// deleted organization) is a 404 that says nothing more. The token rides
/// in the query, which the request log leaves out, and lookups count
/// against the caller's address like sign-in attempts.
#[utoipa::path(get, path = "/api/v1/invitations/lookup", tag = "organizations", params(InvitationToken),
  responses((status = 200, body = InvitationPreview), (status = 404, description = "No such invitation")))]
async fn look_up_invitation(
  State(state): State<AppState>,
  client: Client,
  Query(query): Query<InvitationToken>,
) -> ApiResult<Json<InvitationPreview>> {
  attempt(
    &state,
    &format!("invitation:{:?}", client.ip),
    "too many attempts, try again later",
  )
  .await?;
  let row = sqlx::query!(
    r#"SELECT o.name AS organization, u.name AS "inviter?", i.role, i.expires_at,
              i.accepted_at IS NOT NULL AS "accepted!", i.expires_at <= now() AS "expired!"
       FROM invitations i
       JOIN organizations o ON o.id = i.org_id AND o.deletion_requested_at IS NULL
       LEFT JOIN users u ON u.id = i.invited_by
       WHERE i.token_hash = $1"#,
    hash_token(query.token.trim()),
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("invitation"))?;
  let state = if row.accepted {
    "accepted"
  } else if row.expired {
    "expired"
  } else {
    "pending"
  };
  Ok(Json(InvitationPreview {
    organization: row.organization,
    inviter: row.inviter,
    role: row.role,
    expires_at: row.expires_at,
    state,
  }))
}

/// For a signed-in user joining another organization.
#[utoipa::path(post, path = "/api/v1/invitations/accept", tag = "organizations", request_body = TokenRequest,
  responses((status = 200, body = OrgSummary)))]
async fn accept_invitation(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<TokenRequest>,
) -> ApiResult<Json<OrgSummary>> {
  let user_id = auth.user()?;
  let mut tx = state.db.begin().await?;
  let invitation = sqlx::query!(
    "UPDATE invitations SET accepted_at = now()
     WHERE token_hash = $1 AND accepted_at IS NULL AND expires_at > now() RETURNING id, org_id, role",
    hash_token(&body.token),
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::BadRequest("that invitation is invalid or expired".to_owned()))?;
  crate::api::orgs::join(
    &mut tx,
    invitation.org_id,
    user_id,
    &invitation.role,
    Some(invitation.id),
  )
  .await?;
  let org = sqlx::query_as!(
    OrgSummary,
    r#"SELECT o.id, o.slug, o.name, o.plan, m.role FROM organizations o
       JOIN memberships m ON m.org_id = o.id AND m.user_id = $2 WHERE o.id = $1"#,
    invitation.org_id,
    user_id,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    Scope::Org(invitation.org_id),
    person(user_id, "session", &client),
    "member.joined",
    user_id,
    json!({ "role": invitation.role }),
  )
  .await?;
  tx.commit().await?;
  Ok(Json(org))
}
