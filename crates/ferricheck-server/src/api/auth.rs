use axum::extract::State;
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
use crate::api::orgs::OrgSummary;
use crate::api::types::Page;
use crate::api::types::non_empty;
use crate::auth::{Auth, Client, ClientIp, SESSION_COOKIE, SessionMethod};
use crate::config::SESSION_TTL;
use crate::crypto::{burn_password_check, hash_password, hash_token, new_token, verify_password};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::limiter::{self, Quota};
use crate::mail::{self, Mail};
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
  /// For an API key or agent: the organizations it acts in, with what it
  /// may do in each. A key acts in its own alone.
  pub organizations: Option<Vec<WhoAmIOrg>>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmIUser {
  pub name: String,
  pub email: String,
}

/// One organization a key or an agent acts in.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmIOrg {
  pub slug: String,
  pub name: String,
  /// The role handlers check; `null` where it holds nothing now.
  pub role: Option<String>,
  /// Every scope it holds there.
  pub scopes: Vec<crate::scopes::Scope>,
  /// The projects it reaches and its role in each; `null` when it reaches
  /// every one as an admin.
  pub projects: Option<Vec<crate::api::projects::ProjectGrant>>,
  /// Why it holds nothing there now: the organization's two-factor or
  /// agent policy, or its allowlist refusing the address asking, which
  /// leaves only the organization's name.
  pub refused: Option<String>,
}

/// Get who the credentials are.
///
/// Who the credentials belong to; lets a tool holding only an API key or an
/// agent's token find the organizations it acts in and what it may do in
/// each.
#[utoipa::path(get, path = "/api/v1/whoami", tag = "auth", responses((status = 200, body = WhoAmI)))]
async fn whoami(State(state): State<AppState>, auth: Auth, ip: ClientIp) -> ApiResult<Json<WhoAmI>> {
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
  Ok(Json(match &auth.0 {
    crate::auth::Actor::User { user_id, .. } => WhoAmI {
      kind: "user",
      user: Some(person(*user_id).await?),
      client: None,
      organizations: None,
    },
    crate::auth::Actor::ApiKey {
      org_id,
      role,
      scopes,
      reach,
      agent_run,
      ..
    } => {
      let org = sqlx::query!(
        r#"SELECT slug, name, org_network_admits(id, $2::text::inet) AS "admits!" FROM organizations WHERE id = $1"#,
        org_id,
        ip.0.map(|ip| ip.to_canonical().to_string()),
      )
      .fetch_one(&state.db)
      .await?;
      WhoAmI {
        kind: "api_key",
        user: None,
        client: None,
        // The built-in agent's keys call from inside the server.
        organizations: Some(vec![if org.admits || agent_run.is_some() {
          WhoAmIOrg {
            slug: org.slug,
            name: org.name,
            role: Some(role.as_str().to_owned()),
            scopes: scopes.list(),
            projects: grants(reach),
            refused: None,
          }
        } else {
          refused(org.slug, org.name)
        }]),
      }
    },
    crate::auth::Actor::Share { .. } => return Err(ApiError::Unauthenticated),
    crate::auth::Actor::Agent { user_id, client, .. } => WhoAmI {
      kind: "agent",
      user: Some(person(*user_id).await?),
      client: Some(client.clone()),
      organizations: Some(agent_organizations(&state, &auth.0, ip.0).await?),
    },
  }))
}

/// An organization whose allowlist refuses the address asking: its name,
/// and why it holds nothing there.
fn refused(slug: String, name: String) -> WhoAmIOrg {
  WhoAmIOrg {
    slug,
    name,
    role: None,
    scopes: Vec::new(),
    projects: Some(Vec::new()),
    refused: Some(crate::network::REFUSAL.to_owned()),
  }
}

/// What an agent holds in each organization it acts in, from `ip`.
async fn agent_organizations(
  state: &AppState,
  actor: &crate::auth::Actor,
  ip: Option<std::net::IpAddr>,
) -> ApiResult<Vec<WhoAmIOrg>> {
  let orgs = crate::auth::agent_standings(state, actor, None).await?;
  let mut listed = Vec::with_capacity(orgs.len());
  for org in orgs {
    if !crate::network::admits(state, org.org_id, ip).await? {
      listed.push(refused(org.slug, org.name));
      continue;
    }
    listed.push(match org.held {
      Ok(standing) => WhoAmIOrg {
        slug: org.slug,
        name: org.name,
        role: Some(standing.role.as_str().to_owned()),
        scopes: standing.scopes.list(),
        projects: grants(&standing.reach),
        refused: None,
      },
      Err(refusal) => WhoAmIOrg {
        slug: org.slug,
        name: org.name,
        role: None,
        scopes: Vec::new(),
        projects: Some(Vec::new()),
        refused: Some(ApiError::from(refusal).to_string()),
      },
    });
  }
  Ok(listed)
}

fn grants(reach: &crate::access::Reach) -> Option<Vec<crate::api::projects::ProjectGrant>> {
  match reach {
    crate::access::Reach::Every(_) => None,
    crate::access::Reach::Only { ids, roles, .. } => Some(
      ids
        .iter()
        .zip(roles)
        .map(|(project_id, role)| crate::api::projects::ProjectGrant {
          project_id: *project_id,
          role: *role,
          custom_role_id: None,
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
  /// The organizations whose allowlist admits the address asking.
  pub organizations: Vec<OrgSummary>,
  /// The person's organizations whose allowlist refuses the address
  /// asking: their name and nothing else, so the app can say so and offer
  /// an owner the recovery page.
  pub refused_organizations: Vec<RefusedOrg>,
}

/// An organization of the person's that the address asking is outside of.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusedOrg {
  pub slug: String,
  pub name: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignupRequest {
  pub name: String,
  pub email: String,
  pub password: String,
  /// Joins the organization an invitation is for. Without one the account
  /// belongs to no organization until onboarding makes one.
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
  attempts(state, &[key.to_owned()], refusal).await
}

/// [`attempt`] against every key at once, or none when any is spent.
pub(crate) async fn attempts(state: &AppState, keys: &[String], refusal: &'static str) -> ApiResult<()> {
  let quota = Quota {
    name: "auth",
    limit: state.config.auth_attempts,
    window: std::time::Duration::from_mins(15),
  };
  let buckets: Vec<(String, Quota)> = keys.iter().map(|key| (key.clone(), quota)).collect();
  if limiter::take(&state.db, &buckets).await?.allowed {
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
  second_factor: bool,
) -> ApiResult<String> {
  let token = new_token("fcs");
  sqlx::query!(
    r#"INSERT INTO sessions (user_id, token_hash, user_agent, ip, expires_at, method, sso_org_id, second_factor)
       VALUES ($1, $2, $3, $4::text::inet, now() + make_interval(secs => $5), $6, $7, $8)"#,
    user_id,
    hash_token(&token),
    user_agent,
    ip.0.map(|ip| ip.to_string()),
    SESSION_TTL.as_secs_f64(),
    method.as_str(),
    sso_org,
    second_factor,
  )
  .execute(&state.db)
  .await?;
  Ok(token)
}

struct Invited {
  id: Uuid,
  org_id: Uuid,
  role: String,
}

/// The pending invitation a signup names, which only the address it was
/// sent to may sign up through.
async fn invited(state: &AppState, token: &str, email: &str) -> ApiResult<Invited> {
  let row = sqlx::query!(
    r#"SELECT id, org_id, role, email = $2::text::citext AS "addressed!" FROM invitations
       WHERE token_hash = $1 AND accepted_at IS NULL AND expires_at > now()"#,
    hash_token(token),
    email,
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::BadRequest("that invitation is invalid or expired".to_owned()))?;
  if !row.addressed {
    return Err(ApiError::invalid(
      "email",
      "this invitation was sent to another address; sign up with the address it reached",
    ));
  }
  Ok(Invited {
    id: row.id,
    org_id: row.org_id,
    role: row.role,
  })
}

/// Sign up.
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
    &format!("signup:{}", limiter::address(client.ip)),
    "too many attempts, try again later",
  )
  .await?;
  let name = non_empty("name", &body.name, 100)?;
  let email = normalize_email(&body.email)?;
  check_password(&body.password)?;
  crate::api::sso::refuse_if_sso_required(&state, None, &email).await?;

  let invitation = match &body.invitation {
    Some(token) => Some(invited(&state, token, &email).await?),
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
  // Static SQL with no user input: serialize first-user check and bootstrap
  // so concurrent first signups cannot race on invite enforcement or staff grant.
  sqlx::query("SELECT pg_advisory_xact_lock(hashtext('ferricheck.first_user_signup'))")
    .execute(&mut *tx)
    .await?;
  let first_user = !sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "exists!""#)
    .fetch_one(&mut *tx)
    .await?;
  if invitation.is_none() && !first_user && state.config.signup == crate::config::Signup::Invite {
    return Err(ApiError::Forbidden("signup is by invitation only"));
  }
  // An invited address is verified by the invitation having reached it.
  // When email is disabled on a self-hosted install (FERRICHECK_EMAIL=off
  // with no SMTP server and commercial plans/billing inactive), the first
  // user is auto-verified and made staff so the operator is not locked out
  // of initial setup.
  let email_disabled = state.config.email == crate::config::Email::Off && !state.mailer.configured();
  let self_hosted = !state.config.plans_active() && !state.billing.configured();
  let bootstrap_first_admin = first_user && email_disabled && self_hosted;
  let verified = invitation.is_some() || bootstrap_first_admin;
  let user_id = sqlx::query_scalar!(
    r#"INSERT INTO users (email, name, password_hash, email_verified_at)
       VALUES ($1, $2, $3, CASE WHEN $4 THEN now() END) RETURNING id"#,
    email,
    name,
    password_hash,
    verified,
  )
  .fetch_one(&mut *tx)
  .await?;
  if bootstrap_first_admin {
    // Static SQL with no user input
    sqlx::query("UPDATE users SET email_verified_at = now(), is_staff = true WHERE id = $1")
      .bind(user_id)
      .execute(&mut *tx)
      .await?;
  }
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
  if !verified {
    send_verification(&state, &mut tx, user_id, &email).await?;
  }
  tx.commit().await?;

  let token = start_session(
    &state,
    user_id,
    agent.map(|TypedHeader(a)| a.to_string()),
    ClientIp(client.ip),
    SessionMethod::Password,
    None,
    false,
  )
  .await?;
  let me = load_me(&state, user_id, client.ip).await?;
  Ok((StatusCode::CREATED, jar.add(session_cookie(&state, token)), Json(me)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MfaChallenge {
  /// The password was right; answer `POST /api/v1/auth/mfa` with a code to
  /// finish signing in.
  pub mfa_required: bool,
}

/// Sign in.
///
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
  // The address and the account are each counted, so neither many
  // addresses at one account nor one address at many accounts goes far. The
  // account is named by its address whether or not one holds it, so the
  // limit says nothing about which addresses have accounts.
  let keys = [
    format!("login:{}:{email}", limiter::address(client.ip)),
    format!("password:{email}"),
  ];
  attempts(&state, &keys, "too many attempts, try again in a few minutes").await?;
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
  for key in &keys {
    limiter::forget(&state.db, key).await?;
  }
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
    false,
  )
  .await?;
  Ok(
    (
      jar.add(session_cookie(&state, token)),
      Json(load_me(&state, user_id, client.ip).await?),
    )
      .into_response(),
  )
}

/// Sign out.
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

/// The person `user_id` and their organizations, as the address `ip`
/// sees them: only the name of one whose allowlist refuses it.
pub async fn load_me(state: &AppState, user_id: Uuid, ip: Option<std::net::IpAddr>) -> ApiResult<Me> {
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
  let held = sqlx::query!(
    r#"SELECT o.id, o.slug, o.name, o.plan, m.role, org_network_admits(o.id, $2::text::inet) AS "admits!"
       FROM memberships m JOIN organizations o ON o.id = m.org_id
       WHERE m.user_id = $1 AND o.deletion_requested_at IS NULL AND m.suspended_at IS NULL ORDER BY o.name"#,
    user_id,
    ip.map(|ip| ip.to_canonical().to_string()),
  )
  .fetch_all(&state.db)
  .await?;
  let (mut organizations, mut refused_organizations) = (Vec::new(), Vec::new());
  for org in held {
    if org.admits {
      organizations.push(OrgSummary {
        id: org.id,
        slug: org.slug,
        name: org.name,
        plan: org.plan,
        role: org.role,
      });
    } else {
      refused_organizations.push(RefusedOrg {
        slug: org.slug,
        name: org.name,
      });
    }
  }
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
    refused_organizations,
  })
}

/// Get your account.
#[utoipa::path(get, path = "/api/v1/me", tag = "auth", responses((status = 200, body = Me)))]
async fn me(State(state): State<AppState>, auth: Auth, ip: ClientIp) -> ApiResult<Json<Me>> {
  Ok(Json(load_me(&state, auth.user()?, ip.0).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMe {
  pub name: Option<String>,
  pub weekly_digest: Option<bool>,
  pub theme: Option<Theme>,
}

/// Update your account.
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
  Ok(Json(load_me(&state, user_id, client.ip).await?))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangePassword {
  pub current_password: String,
  pub new_password: String,
}

/// Change your password.
///
/// Signs out every other session and disconnects every agent the account
/// authorized, as a reset does. An account with no password gets its first
/// through the emailed reset link (`/auth/forgot-password`), never from a
/// session alone, which may be borrowed.
#[utoipa::path(post, path = "/api/v1/me/password", tag = "auth", request_body = ChangePassword,
  responses((status = 204), (status = 409, description = "The account has no password; reset it by email")))]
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
    .await?
    .ok_or_else(|| {
      ApiError::Conflict("this account has no password yet; set one through the link we email you".to_owned())
    })?;
  attempt(
    &state,
    &format!("reauth:{user_id}"),
    "too many attempts, try again later",
  )
  .await?;
  let given = body.current_password;
  let ok = tokio::task::spawn_blocking(move || verify_password(&given, &current))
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
  let disconnected = sqlx::query!(
    "UPDATE oauth_grants SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    user_id
  )
  .execute(&mut *tx)
  .await?
  .rows_affected();
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user_id),
    person(user_id, "session", &client),
    "auth.password_changed",
    user_id,
    json!({ "agentsDisconnected": disconnected }),
  )
  .await?;
  tx.commit().await?;
  Ok(StatusCode::NO_CONTENT)
}

async fn issue_email_token(
  conn: &mut sqlx::PgConnection,
  user_id: Uuid,
  purpose: &str,
  hours: f64,
) -> ApiResult<String> {
  let token = new_token("fce");
  sqlx::query!(
    "INSERT INTO email_tokens (user_id, purpose, token_hash, expires_at) VALUES ($1, $2, $3, now() + make_interval(hours => $4::float8::int))",
    user_id,
    purpose,
    hash_token(&token),
    hours,
  )
  .execute(&mut *conn)
  .await?;
  Ok(token)
}

/// Issues a verification link and queues the email carrying it, both in
/// the caller's transaction.
async fn send_verification(
  state: &AppState,
  conn: &mut sqlx::PgConnection,
  user_id: Uuid,
  email: &str,
) -> ApiResult<()> {
  let token = issue_email_token(conn, user_id, "verify", 48.0).await?;
  let link = state.config.link(&format!("/verify-email?token={token}"));
  if !state.mailer.configured() {
    tracing::info!(to = %email, url = %link, "SMTP disabled; verification link logged");
  }
  mail::queue(
    &mut *conn,
    &state.crypto,
    mail::Kind::Verify,
    &Mail {
      to: email.to_owned(),
      subject: "Confirm your email for ferricheck".to_owned(),
      text: format!("Confirm your email address by opening this link:\n\n{link}\n\nIt expires in 48 hours."),
      html: None,
    },
  )
  .await
  .map_err(ApiError::Internal)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct TokenRequest {
  pub token: String,
}

/// Verify an email address.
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

/// Resend the verification email.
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
    let mut tx = state.db.begin().await?;
    send_verification(&state, &mut tx, user_id, &row.email).await?;
    tx.commit().await?;
  }
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ForgotPassword {
  pub email: String,
}

/// Request a password reset.
///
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
    &format!("forgot:{}", limiter::address(client.ip)),
    "too many attempts, try again later",
  )
  .await?;
  if let Some(user) = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", email)
    .fetch_optional(&state.db)
    .await?
  {
    let mut tx = state.db.begin().await?;
    let token = issue_email_token(&mut tx, user, "reset", 1.0).await?;
    audit::write(
      &mut *tx,
      Scope::MemberOrgs(user),
      person(user, "password", &client),
      "auth.password_reset_requested",
      user,
      json!({ "email": email }),
    )
    .await?;
    let link = state.config.link(&format!("/reset-password?token={token}"));
    if !state.mailer.configured() {
      tracing::info!(to = %email, url = %link, "SMTP disabled; password reset link logged");
    }
    mail::queue(
      &mut *tx,
      &state.crypto,
      mail::Kind::Reset,
      &Mail {
        to: email,
        subject: "Reset your ferricheck password".to_owned(),
        text: format!("Choose a new password here:\n\n{link}\n\nThe link expires in an hour. If you did not ask for this, ignore it."),
        html: None,
      },
    )
    .await
    .map_err(ApiError::Internal)?;
    tx.commit().await?;
  }
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ResetPassword {
  pub token: String,
  pub password: String,
}

/// Reset a password.
///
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

/// List your sessions.
#[utoipa::path(get, path = "/api/v1/me/sessions", tag = "auth", params(crate::api::types::Cursor), responses((status = 200, body = Page<SessionInfo>)))]
async fn list_sessions(
  State(state): State<AppState>,
  auth: Auth,
  crate::extract::Query(cursor): crate::extract::Query<crate::api::types::Cursor>,
) -> ApiResult<Json<Page<SessionInfo>>> {
  let user_id = auth.user()?;
  let current = match auth.0 {
    crate::auth::Actor::User { session_id, .. } => session_id,
    crate::auth::Actor::ApiKey { .. } | crate::auth::Actor::Agent { .. } | crate::auth::Actor::Share { .. } => {
      Uuid::nil()
    },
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
  Ok(Json(Page::after(sessions, &cursor, |item| item.id)))
}

/// Sign out a session.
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
  /// The address it was sent to, which only that address's account may
  /// accept it with; whoever holds the link received it there.
  pub email: String,
  /// The projects the invitee reaches once they accept, by name and slug.
  pub projects: Vec<InvitedProject>,
  /// The person who sent it, unless their account has gone since.
  pub inviter: Option<String>,
  pub role: String,
  pub expires_at: DateTime<Utc>,
  /// `pending`, `expired` or `accepted`.
  pub state: &'static str,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct InvitedProject {
  pub slug: String,
  pub name: String,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct InvitationToken {
  pub token: String,
}

/// Look up an invitation.
///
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
    &format!("invitation:{}", limiter::address(client.ip)),
    "too many attempts, try again later",
  )
  .await?;
  let row = sqlx::query!(
    r#"SELECT o.name AS organization, u.name AS "inviter?", i.role, i.expires_at, i.email::text AS "email!",
              i.accepted_at IS NOT NULL AS "accepted!", i.expires_at <= now() AS "expired!",
              coalesce((SELECT array_agg(p.slug ORDER BY p.name) FROM invitation_projects ip
                        JOIN projects p ON p.id = ip.project_id AND p.deleted_at IS NULL
                        WHERE ip.invitation_id = i.id), '{}') AS "project_slugs!",
              coalesce((SELECT array_agg(p.name ORDER BY p.name) FROM invitation_projects ip
                        JOIN projects p ON p.id = ip.project_id AND p.deleted_at IS NULL
                        WHERE ip.invitation_id = i.id), '{}') AS "project_names!"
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
    email: row.email,
    projects: row
      .project_slugs
      .into_iter()
      .zip(row.project_names)
      .map(|(slug, name)| InvitedProject { slug, name })
      .collect(),
    inviter: row.inviter,
    role: row.role,
    expires_at: row.expires_at,
    state,
  }))
}

/// Accept an invitation.
///
/// For a signed-in user joining another organization. Only the account
/// with the address the invitation was sent to may accept it, so a link
/// forwarded or leaked lets nobody else in.
#[utoipa::path(post, path = "/api/v1/invitations/accept", tag = "organizations", request_body = TokenRequest,
  responses((status = 200, body = OrgSummary),
    (status = 403, description = "The invitation was sent to another address")))]
async fn accept_invitation(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Json(body): Json<TokenRequest>,
) -> ApiResult<Json<OrgSummary>> {
  let user_id = auth.user()?;
  let mut tx = state.db.begin().await?;
  let invitation = sqlx::query!(
    r#"SELECT i.id, i.org_id, i.role, i.email = u.email AS "addressed!"
       FROM invitations i JOIN users u ON u.id = $2
       WHERE i.token_hash = $1 AND i.accepted_at IS NULL AND i.expires_at > now() FOR UPDATE OF i"#,
    hash_token(&body.token),
    user_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .ok_or(ApiError::BadRequest("that invitation is invalid or expired".to_owned()))?;
  if !invitation.addressed {
    return Err(ApiError::Forbidden(
      "this invitation was sent to another address; sign in with the account for that address to accept it",
    ));
  }
  sqlx::query!(
    "UPDATE invitations SET accepted_at = now() WHERE id = $1",
    invitation.id
  )
  .execute(&mut *tx)
  .await?;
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

/// Hands an account whose address was never proven to the person an
/// identity provider or SCIM now vouches holds the address. Anyone could
/// have signed up with it, so nothing they set up survives: the password,
/// the second factor and its recovery codes, every session, the API keys
/// the account made and the agents it connected. The account is verified
/// from here on. A verified account is left as it is.
pub(crate) async fn claim_unproven(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  user: Uuid,
  actor: audit::Actor<'_>,
) -> ApiResult<()> {
  let claimed = sqlx::query_scalar!(
    r#"UPDATE users SET password_hash = NULL, totp_secret = NULL, totp_enabled_at = NULL, totp_last_step = NULL,
                        email_verified_at = now()
       WHERE id = $1 AND email_verified_at IS NULL RETURNING email::text AS "email!""#,
    user
  )
  .fetch_optional(&mut **tx)
  .await?;
  let Some(email) = claimed else {
    return Ok(());
  };
  sqlx::query!("DELETE FROM recovery_codes WHERE user_id = $1", user)
    .execute(&mut **tx)
    .await?;
  let sessions = sqlx::query!("DELETE FROM sessions WHERE user_id = $1", user)
    .execute(&mut **tx)
    .await?
    .rows_affected();
  sqlx::query!("DELETE FROM mfa_challenges WHERE user_id = $1", user)
    .execute(&mut **tx)
    .await?;
  let keys = sqlx::query!(
    "UPDATE api_keys SET revoked_at = now() WHERE created_by = $1 AND revoked_at IS NULL",
    user
  )
  .execute(&mut **tx)
  .await?
  .rows_affected();
  let agents = sqlx::query!(
    "UPDATE oauth_grants SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    user
  )
  .execute(&mut **tx)
  .await?
  .rows_affected();
  audit::write(
    &mut **tx,
    Scope::MemberOrgs(user),
    actor,
    "auth.unproven_account_claimed",
    user,
    json!({ "email": email, "sessionsEnded": sessions, "keysRevoked": keys, "agentsDisconnected": agents }),
  )
  .await?;
  Ok(())
}
