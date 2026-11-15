//! Sign-in with GitHub and Google: authorization code with PKCE. The state,
//! code verifier and return path travel in an encrypted, short-lived cookie,
//! so the server keeps nothing between the two legs. Only an email the
//! provider has verified links to or creates an account.

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::audit::{self, Scope};
use crate::api::auth::{person, session_cookie, start_session};
use crate::api::mfa;
use crate::api::types::Page;
use crate::auth::{Client, ClientIp, SessionMethod};
use crate::config::Signup;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path, Query};
use crate::state::AppState;

const STATE_COOKIE: &str = "fc_oauth";
const STATE_TTL_SECONDS: i64 = 600;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(providers))
    .routes(routes!(start))
    .routes(routes!(callback))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
  Github,
  Google,
}

impl Provider {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Github => "github",
      Self::Google => "google",
    }
  }

  fn parse(name: &str) -> ApiResult<Self> {
    match name {
      "github" => Ok(Self::Github),
      "google" => Ok(Self::Google),
      _ => Err(ApiError::NotFound("identity provider")),
    }
  }

  fn credentials(self, state: &AppState) -> Option<(String, String)> {
    let config = &state.config;
    let (id, secret) = match self {
      Self::Github => (&config.github_client_id, &config.github_client_secret),
      Self::Google => (&config.google_client_id, &config.google_client_secret),
    };
    Some((id.clone()?, secret.clone()?))
  }

  /// `(authorize, token, userinfo)`.
  fn endpoints(self, state: &AppState) -> (String, String, String) {
    if let Some(base) = &state.config.oauth_test_base {
      let at = |path: &str| format!("{}/{}/{path}", base.as_str().trim_end_matches('/'), self.as_str());
      return (at("authorize"), at("token"), at("userinfo"));
    }
    match self {
      Self::Github => (
        "https://github.com/login/oauth/authorize".to_owned(),
        "https://github.com/login/oauth/access_token".to_owned(),
        "https://api.github.com/user".to_owned(),
      ),
      Self::Google => (
        "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
        "https://oauth2.googleapis.com/token".to_owned(),
        "https://openidconnect.googleapis.com/v1/userinfo".to_owned(),
      ),
    }
  }

  const fn scope(self) -> &'static str {
    match self {
      Self::Github => "read:user user:email",
      Self::Google => "openid email profile",
    }
  }
}

fn redirect_uri(state: &AppState, provider: Provider) -> String {
  state
    .config
    .link(&format!("/api/v1/auth/oauth/{}/callback", provider.as_str()))
}

/// List sign-in providers.
#[utoipa::path(get, path = "/api/v1/auth/providers", tag = "auth", responses((status = 200, body = Page<Provider>)))]
async fn providers(State(state): State<AppState>) -> Json<Page<Provider>> {
  Json(Page::all(
    [Provider::Github, Provider::Google]
      .into_iter()
      .filter(|p| p.credentials(&state).is_some())
      .collect(),
  ))
}

#[derive(Serialize, Deserialize)]
struct Pending {
  provider: Provider,
  state: String,
  verifier: String,
  redirect: String,
  expires: i64,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StartQuery {
  /// A path in the web app to land on afterwards.
  pub redirect: Option<String>,
}

fn random() -> String {
  let bytes: [u8; 32] = rand::rng().random();
  URL_SAFE_NO_PAD.encode(bytes)
}

/// A relative path in the web app, never another site.
pub(crate) fn safe_redirect(path: Option<&str>) -> String {
  match path {
    Some(path) if path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') => path.to_owned(),
    _ => "/".to_owned(),
  }
}

/// Start a provider sign-in.
#[utoipa::path(get, path = "/api/v1/auth/oauth/{provider}/start", tag = "auth",
  params(("provider" = String, Path), StartQuery), responses((status = 303, description = "To the provider")))]
async fn start(
  State(state): State<AppState>,
  Path(provider): Path<String>,
  Query(query): Query<StartQuery>,
  jar: CookieJar,
) -> ApiResult<Response> {
  let provider = Provider::parse(&provider)?;
  let (client_id, _) = provider
    .credentials(&state)
    .ok_or(ApiError::NotFound("identity provider"))?;
  let pending = Pending {
    provider,
    state: random(),
    verifier: random(),
    redirect: safe_redirect(query.redirect.as_deref()),
    expires: Utc::now().timestamp() + STATE_TTL_SECONDS,
  };
  let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(pending.verifier.as_bytes()));
  let (authorize, _, _) = provider.endpoints(&state);
  let mut url = url::Url::parse(&authorize).map_err(|e| ApiError::Internal(e.into()))?;
  url
    .query_pairs_mut()
    .append_pair("client_id", &client_id)
    .append_pair("redirect_uri", &redirect_uri(&state, provider))
    .append_pair("response_type", "code")
    .append_pair("scope", provider.scope())
    .append_pair("state", &pending.state)
    .append_pair("code_challenge", &challenge)
    .append_pair("code_challenge_method", "S256");
  let sealed = URL_SAFE_NO_PAD.encode(state.crypto.seal_json(crate::crypto::Purpose::OauthState, &pending)?);
  // Lax, so the cookie comes back on the provider's top-level redirect.
  let cookie = Cookie::build((STATE_COOKIE, sealed))
    .http_only(true)
    .secure(state.config.cookie_secure())
    .same_site(SameSite::Lax)
    .path("/api/v1/auth/oauth")
    .max_age(time::Duration::seconds(STATE_TTL_SECONDS))
    .build();
  Ok((jar.add(cookie), [(LOCATION, url.to_string())], StatusCode::SEE_OTHER).into_response())
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CallbackQuery {
  pub code: Option<String>,
  pub state: Option<String>,
  pub error: Option<String>,
}

/// Who the provider says this is.
struct Identity {
  subject: String,
  email: String,
  name: String,
}

/// Finish a provider sign-in.
#[utoipa::path(get, path = "/api/v1/auth/oauth/{provider}/callback", tag = "auth",
  params(("provider" = String, Path), CallbackQuery), responses((status = 303, description = "Into the app, signed in")))]
async fn callback(
  State(state): State<AppState>,
  Path(provider): Path<String>,
  Query(query): Query<CallbackQuery>,
  client: Client,
  jar: CookieJar,
) -> Response {
  let result = finish(&state, &provider, &query, &jar, &client).await;
  // The state is single-use whatever happened.
  let jar = jar.remove(Cookie::build(STATE_COOKIE).path("/api/v1/auth/oauth"));
  match result {
    Ok(Signed::In { session, redirect }) => (
      jar.add(session_cookie(&state, session)),
      [(LOCATION, state.config.link(&redirect))],
      StatusCode::SEE_OTHER,
    )
      .into_response(),
    Ok(Signed::OwesFactor { challenge, redirect }) => {
      let target = format!(
        "/login/mfa?redirect={}",
        url::form_urlencoded::byte_serialize(redirect.as_bytes()).collect::<String>()
      );
      (
        jar.add(challenge),
        [(LOCATION, state.config.link(&target))],
        StatusCode::SEE_OTHER,
      )
        .into_response()
    },
    Err(error) => {
      let message = match error {
        ApiError::Internal(error) => {
          tracing::warn!(error = %format!("{error:#}"), "sign-in with a provider failed");
          "sign-in failed; try again".to_owned()
        },
        other => other.to_string(),
      };
      let target = format!(
        "/login?error={}",
        url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>()
      );
      (jar, [(LOCATION, state.config.link(&target))], StatusCode::SEE_OTHER).into_response()
    },
  }
}

enum Signed {
  In {
    session: String,
    redirect: String,
  },
  /// The account has a second factor still to give.
  OwesFactor {
    challenge: Cookie<'static>,
    redirect: String,
  },
}

async fn finish(
  state: &AppState,
  provider: &str,
  query: &CallbackQuery,
  jar: &CookieJar,
  client: &Client,
) -> ApiResult<Signed> {
  let provider = Provider::parse(provider)?;
  if let Some(error) = &query.error {
    return Err(ApiError::BadRequest(format!("the provider declined: {error}")));
  }
  let sealed = jar
    .get(STATE_COOKIE)
    .ok_or_else(|| ApiError::BadRequest("the sign-in expired; start again".to_owned()))?;
  let bytes = URL_SAFE_NO_PAD
    .decode(sealed.value())
    .map_err(|_| ApiError::BadRequest("bad sign-in state".to_owned()))?;
  let pending: Pending = state
    .crypto
    .open_json(crate::crypto::Purpose::OauthState, &bytes)
    .map_err(|_| ApiError::BadRequest("bad sign-in state".to_owned()))?;
  if pending.provider != provider
    || query.state.as_deref() != Some(pending.state.as_str())
    || pending.expires < Utc::now().timestamp()
  {
    return Err(ApiError::BadRequest(
      "the sign-in expired or was tampered with; start again".to_owned(),
    ));
  }
  let code = query
    .code
    .as_deref()
    .ok_or_else(|| ApiError::BadRequest("the provider sent no code".to_owned()))?;
  let identity = identify(state, provider, code, &pending.verifier).await?;
  // Before an account is made or linked for an address that may only come
  // in through its organization's provider; again after, for an identity
  // already linked to an account under another address.
  let holder = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", identity.email)
    .fetch_optional(&state.db)
    .await?;
  crate::api::sso::refuse_if_sso_required(state, holder, &identity.email).await?;
  let user = account_for(state, provider, &identity, client).await?;
  let email = sqlx::query_scalar!(r#"SELECT email::text AS "email!" FROM users WHERE id = $1"#, user)
    .fetch_one(&state.db)
    .await?;
  crate::api::sso::refuse_if_sso_required(state, Some(user), &email).await?;
  if mfa::enrolled(state, user).await? {
    let challenge = mfa::challenge(state, user, SessionMethod::OAuth, &pending.redirect).await?;
    return Ok(Signed::OwesFactor {
      challenge,
      redirect: pending.redirect,
    });
  }
  audit::write(
    &state.db,
    Scope::MemberOrgs(user),
    person(user, provider.as_str(), client),
    "auth.login",
    user,
    serde_json::json!({ "email": identity.email, "provider": provider.as_str() }),
  )
  .await?;
  let session = start_session(
    state,
    user,
    client.user_agent.clone(),
    ClientIp(client.ip),
    SessionMethod::OAuth,
    None,
    false,
  )
  .await?;
  Ok(Signed::In {
    session,
    redirect: pending.redirect,
  })
}

async fn identify(state: &AppState, provider: Provider, code: &str, verifier: &str) -> ApiResult<Identity> {
  let (client_id, secret) = provider
    .credentials(state)
    .ok_or(ApiError::NotFound("identity provider"))?;
  let (_, token_url, userinfo_url) = provider.endpoints(state);
  let redirect = redirect_uri(state, provider);
  let form = [
    ("client_id", client_id.as_str()),
    ("client_secret", secret.as_str()),
    ("code", code),
    ("redirect_uri", redirect.as_str()),
    ("grant_type", "authorization_code"),
    ("code_verifier", verifier),
  ];
  let token: serde_json::Value = state
    .http
    .post(&token_url)
    .header("accept", "application/json")
    .form(&form)
    .send()
    .await
    .map_err(anyhow::Error::from)?
    .json()
    .await
    .map_err(anyhow::Error::from)?;
  let access = token["access_token"]
    .as_str()
    .ok_or_else(|| ApiError::BadRequest("the provider did not accept the sign-in".to_owned()))?;
  let get = |url: String| async move {
    state
      .http
      .get(url)
      .bearer_auth(access)
      .header("accept", "application/json")
      .send()
      .await
      .and_then(reqwest::Response::error_for_status)
      .map_err(anyhow::Error::from)?
      .json::<serde_json::Value>()
      .await
      .map_err(anyhow::Error::from)
  };
  let info = get(userinfo_url.clone()).await?;
  let unverified = || ApiError::Forbidden("the provider has no verified email for this account");
  match provider {
    Provider::Google => {
      if info["email_verified"] != serde_json::Value::Bool(true) {
        return Err(unverified());
      }
      Ok(Identity {
        subject: info["sub"].as_str().unwrap_or_default().to_owned(),
        email: info["email"].as_str().ok_or_else(unverified)?.to_lowercase(),
        name: info["name"].as_str().unwrap_or("").to_owned(),
      })
    },
    Provider::Github => {
      // The profile's email may be hidden or unverified; the emails list
      // says which address is primary and verified.
      let emails_url = if state.config.oauth_test_base.is_some() {
        userinfo_url.replace("/userinfo", "/emails")
      } else {
        "https://api.github.com/user/emails".to_owned()
      };
      let emails = get(emails_url).await?;
      let email = emails
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["primary"] == true && e["verified"] == true)
        .and_then(|e| e["email"].as_str())
        .ok_or_else(unverified)?
        .to_lowercase();
      Ok(Identity {
        subject: info["id"].as_i64().map(|id| id.to_string()).unwrap_or_default(),
        name: info["name"]
          .as_str()
          .or_else(|| info["login"].as_str())
          .unwrap_or("")
          .to_owned(),
        email,
      })
    },
  }
}

/// The user an identity signs in as: the one it is linked to, else the
/// account with its verified email (linking it, and claiming it from
/// whoever made it if that address was never proven), else a new account
/// when signup allows one.
async fn account_for(
  state: &AppState,
  provider: Provider,
  identity: &Identity,
  client: &Client,
) -> ApiResult<uuid::Uuid> {
  if identity.subject.is_empty() {
    return Err(ApiError::BadRequest("the provider sent no account id".to_owned()));
  }
  let mut tx = state.db.begin().await?;
  if let Some(user) = sqlx::query_scalar!(
    "SELECT user_id FROM identities WHERE provider = $1 AND subject = $2",
    provider.as_str(),
    identity.subject
  )
  .fetch_optional(&mut *tx)
  .await?
  {
    return Ok(user);
  }
  let existing = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", identity.email)
    .fetch_optional(&mut *tx)
    .await?;
  let user = if let Some(user) = existing {
    crate::api::auth::claim_unproven(&mut tx, user, person(user, provider.as_str(), client)).await?;
    user
  } else {
    create_user(&mut tx, state, identity).await?
  };
  sqlx::query!(
    "INSERT INTO identities (provider, subject, user_id, email) VALUES ($1, $2, $3, $4)",
    provider.as_str(),
    identity.subject,
    user,
    identity.email
  )
  .execute(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    Scope::MemberOrgs(user),
    person(user, provider.as_str(), client),
    "auth.identity_linked",
    user,
    serde_json::json!({ "email": identity.email, "provider": provider.as_str() }),
  )
  .await?;
  tx.commit().await?;
  Ok(user)
}

/// A new account for an identity, when signup allows one.
async fn create_user(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  state: &AppState,
  identity: &Identity,
) -> ApiResult<uuid::Uuid> {
  let first = !sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "e!""#)
    .fetch_one(&mut **tx)
    .await?;
  let invited = sqlx::query_scalar!(
    r#"SELECT EXISTS (SELECT 1 FROM invitations WHERE email = $1 AND accepted_at IS NULL AND expires_at > now()) AS "e!""#,
    identity.email
  )
  .fetch_one(&mut **tx)
  .await?;
  if state.config.signup == Signup::Invite && !first && !invited {
    return Err(ApiError::Forbidden("signup is by invitation only"));
  }
  let name = if identity.name.trim().is_empty() {
    identity.email.split('@').next().unwrap_or("")
  } else {
    &identity.name
  };
  // Never staff, the first account included: staff is granted on the
  // control plane's host (`ferricheck-server operator`).
  let id = sqlx::query_scalar!(
    "INSERT INTO users (email, name, email_verified_at) VALUES ($1, $2, now()) RETURNING id",
    identity.email,
    name.trim(),
  )
  .fetch_one(&mut **tx)
  .await?;
  Ok(id)
}

#[cfg(test)]
mod tests {
  use super::safe_redirect;

  #[test]
  fn redirects_stay_in_the_app() {
    assert_eq!(safe_redirect(Some("/acme/checks")), "/acme/checks");
    assert_eq!(safe_redirect(Some("//evil.example.com")), "/");
    assert_eq!(safe_redirect(Some("https://evil.example.com")), "/");
    assert_eq!(safe_redirect(Some("/\\evil.example.com")), "/");
    assert_eq!(safe_redirect(None), "/");
  }
}
