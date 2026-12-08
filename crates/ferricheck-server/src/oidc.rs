//! The relying-party side of `OpenID Connect`, over the `openidconnect` crate:
//! discovery, the authorization request (PKCE S256, `state`, `nonce`), the
//! code exchange and ID token verification. Every request to a provider
//! goes through the egress client, because the issuer is a URL a customer
//! typed: it must not reach the control plane's own network or follow a
//! redirect, and its answers are read only up to a bound.

use std::pin::Pin;

use openidconnect::core::{
  CoreAuthenticationFlow, CoreClient, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
  CoreProviderMetadata,
};
use openidconnect::{
  AccessTokenHash, AdditionalClaims, AsyncHttpClient, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
  HttpRequest, HttpResponse, IdToken, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
  RedirectUrl, Scope, TokenResponse,
};
use serde::{Deserialize, Serialize};

/// Discovery documents, key sets and token responses are small; a provider
/// answering with more is refused rather than buffered.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
  #[error(transparent)]
  Request(#[from] reqwest::Error),
  #[error(transparent)]
  Egress(#[from] crate::egress::Error),
  #[error(transparent)]
  Http(#[from] http::Error),
  #[error("the response is larger than {MAX_RESPONSE_BYTES} bytes")]
  TooLarge,
}

/// The `openidconnect` HTTP client interface over the egress client, so
/// every endpoint a discovery document names is checked as the issuer is.
pub struct Http<'a>(pub &'a crate::egress::Egress);

impl<'c> AsyncHttpClient<'c> for Http<'_> {
  type Error = HttpError;
  type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpError>> + Send + 'c>>;

  fn call(&'c self, request: HttpRequest) -> Self::Future {
    Box::pin(async move {
      let request = reqwest::Request::try_from(request)?;
      let mut response = self.0.execute(request).await?;
      let mut builder = http::Response::builder().status(response.status());
      for (name, value) in response.headers() {
        builder = builder.header(name, value);
      }
      let mut body = Vec::new();
      while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
          return Err(HttpError::TooLarge);
        }
        body.extend_from_slice(&chunk);
      }
      Ok(builder.body(body)?)
    })
  }
}

/// Claims beyond the standard ones, so a groups claim of any name can be read.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtraClaims {
  #[serde(flatten)]
  pub claims: serde_json::Map<String, serde_json::Value>,
}

impl AdditionalClaims for ExtraClaims {}

type SsoIdToken = IdToken<ExtraClaims, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;

/// Asymmetric signatures only: an HMAC signed with the client secret would
/// let anyone holding the secret mint identities.
pub(crate) const ALLOWED_ALGORITHMS: [CoreJwsSigningAlgorithm; 10] = [
  CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
  CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha384,
  CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha512,
  CoreJwsSigningAlgorithm::RsaSsaPssSha256,
  CoreJwsSigningAlgorithm::RsaSsaPssSha384,
  CoreJwsSigningAlgorithm::RsaSsaPssSha512,
  CoreJwsSigningAlgorithm::EcdsaP256Sha256,
  CoreJwsSigningAlgorithm::EcdsaP384Sha384,
  CoreJwsSigningAlgorithm::EcdsaP521Sha512,
  CoreJwsSigningAlgorithm::EdDsa,
];

/// An organization's provider, as discovery describes it.
pub struct Provider {
  metadata: CoreProviderMetadata,
  client_id: String,
  client_secret: String,
  redirect: String,
}

/// What to remember between the two legs of a sign-in.
pub struct Started {
  pub url: String,
  pub state: String,
  pub nonce: String,
  pub verifier: String,
}

/// Who the provider says signed in.
#[derive(Debug)]
pub struct Identity {
  pub subject: String,
  pub email: String,
  pub name: Option<String>,
  pub groups: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
  #[error("the identity provider's configuration could not be read: {0}")]
  Discovery(String),
  #[error("the identity provider did not accept the sign-in: {0}")]
  Exchange(String),
  #[error("the identity provider's answer failed verification: {0}")]
  Verification(String),
  #[error("the identity provider sent no {0}")]
  Missing(&'static str),
  #[error("the identity provider says this email address is not verified")]
  Unverified,
}

impl Provider {
  /// Fetches the discovery document and key set. The issuer the document
  /// names must be the one configured, or discovery fails.
  pub async fn discover(
    http: &crate::egress::Egress,
    issuer: &str,
    client_id: String,
    client_secret: String,
    redirect: String,
  ) -> Result<Self, Error> {
    let issuer = IssuerUrl::new(issuer.to_owned()).map_err(|e| Error::Discovery(e.to_string()))?;
    let metadata = CoreProviderMetadata::discover_async(issuer, &Http(http))
      .await
      .map_err(|e| Error::Discovery(error_chain(&e)))?;
    Ok(Self {
      metadata,
      client_id,
      client_secret,
      redirect,
    })
  }

  fn client(
    &self,
  ) -> Result<
    CoreClient<
      openidconnect::EndpointSet,
      openidconnect::EndpointNotSet,
      openidconnect::EndpointNotSet,
      openidconnect::EndpointNotSet,
      openidconnect::EndpointMaybeSet,
      openidconnect::EndpointMaybeSet,
    >,
    Error,
  > {
    Ok(
      CoreClient::from_provider_metadata(
        self.metadata.clone(),
        ClientId::new(self.client_id.clone()),
        Some(ClientSecret::new(self.client_secret.clone())),
      )
      .set_redirect_uri(RedirectUrl::new(self.redirect.clone()).map_err(|e| Error::Discovery(e.to_string()))?),
    )
  }

  /// The authorization URL, with a fresh state, nonce and PKCE verifier.
  /// `login_hint` saves typing the address again at the provider.
  pub fn start(&self, login_hint: Option<&str>) -> Result<Started, Error> {
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let client = self.client()?;
    let mut request = client
      .authorize_url(
        CoreAuthenticationFlow::AuthorizationCode,
        CsrfToken::new_random,
        Nonce::new_random,
      )
      .add_scope(Scope::new("email".to_owned()))
      .add_scope(Scope::new("profile".to_owned()))
      .set_pkce_challenge(challenge);
    if let Some(hint) = login_hint {
      request = request.add_extra_param("login_hint", hint.to_owned());
    }
    let (url, state, nonce) = request.url();
    Ok(Started {
      url: url.to_string(),
      state: state.secret().clone(),
      nonce: nonce.secret().clone(),
      verifier: verifier.secret().clone(),
    })
  }

  /// Exchanges the code and verifies the ID token: signature against the
  /// provider's keys, issuer, audience, expiry, the nonce this sign-in
  /// sent, and the access token hash when the token carries one.
  pub async fn finish(
    &self,
    http: &crate::egress::Egress,
    code: &str,
    verifier: &str,
    nonce: &str,
    groups_claim: &str,
  ) -> Result<Identity, Error> {
    let client = self.client()?;
    let response = client
      .exchange_code(AuthorizationCode::new(code.to_owned()))
      .map_err(|e| Error::Exchange(e.to_string()))?
      .set_pkce_verifier(PkceCodeVerifier::new(verifier.to_owned()))
      .request_async(&Http(http))
      .await
      .map_err(|e| Error::Exchange(error_chain(&e)))?;
    let core_token = response.id_token().ok_or(Error::Missing("ID token"))?;
    let token: SsoIdToken = core_token
      .to_string()
      .parse()
      .map_err(|e: serde_json::Error| Error::Verification(e.to_string()))?;
    let token_verifier = client.id_token_verifier().set_allowed_algs(ALLOWED_ALGORITHMS);
    let claims = token
      .claims(&token_verifier, &Nonce::new(nonce.to_owned()))
      .map_err(|e| Error::Verification(e.to_string()))?;
    if let Some(expected) = claims.access_token_hash() {
      let algorithm = token.signing_alg().map_err(|e| Error::Verification(e.to_string()))?;
      let key = token
        .signing_key(&token_verifier)
        .map_err(|e| Error::Verification(e.to_string()))?;
      let actual = AccessTokenHash::from_token(response.access_token(), algorithm, key)
        .map_err(|e| Error::Verification(e.to_string()))?;
      if actual != *expected {
        return Err(Error::Verification(
          "the access token does not match the ID token".to_owned(),
        ));
      }
    }
    if claims.email_verified() == Some(false) {
      return Err(Error::Unverified);
    }
    let email = claims
      .email()
      .map(|email| email.as_str().trim().to_lowercase())
      .filter(|email| !email.is_empty())
      .ok_or(Error::Missing("email address"))?;
    let name = claims
      .name()
      .and_then(|name| name.get(None))
      .map(|name| name.as_str().to_owned());
    let groups = match claims.additional_claims().claims.get(groups_claim) {
      Some(serde_json::Value::Array(values)) => values
        .iter()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect(),
      Some(serde_json::Value::String(one)) => vec![one.clone()],
      _ => Vec::new(),
    };
    Ok(Identity {
      subject: claims.subject().as_str().to_owned(),
      email,
      name,
      groups,
    })
  }
}

pub(crate) fn error_chain(error: &dyn std::error::Error) -> String {
  let mut text = error.to_string();
  let mut source = error.source();
  while let Some(cause) = source {
    text.push_str(": ");
    text.push_str(&cause.to_string());
    source = cause.source();
  }
  text
}

#[cfg(test)]
mod tests {
  use std::future::ready;

  use axum::Json;
  use axum::routing::get;
  use serde_json::json;

  use super::*;

  #[tokio::test]
  async fn endpoints_a_discovery_document_names_are_checked() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let issuer = format!("http://idp.example.com:{}", address.port());
    let document = json!({
      "issuer": issuer,
      "authorization_endpoint": format!("{issuer}/authorize"),
      "token_endpoint": "http://169.254.169.254/latest/meta-data/iam/security-credentials/",
      "jwks_uri": format!("{issuer}/jwks"),
      "response_types_supported": ["code"],
      "subject_types_supported": ["public"],
      "id_token_signing_alg_values_supported": ["RS256"],
    });
    let app = axum::Router::new()
      .route("/.well-known/openid-configuration", get(move || ready(Json(document))))
      .route("/jwks", get(|| ready(Json(json!({ "keys": [] })))));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let egress = crate::egress::Egress::resolving("idp.example.com", address);
    let provider = Provider::discover(
      &egress,
      &issuer,
      "client".to_owned(),
      "secret".to_owned(),
      "https://ferricheck.example.com/callback".to_owned(),
    )
    .await
    .unwrap();
    let error = provider
      .finish(&egress, "code", "verifier", "nonce", "groups")
      .await
      .unwrap_err();
    assert!(
      error
        .to_string()
        .contains("169.254.169.254 is a cloud metadata address"),
      "{error}"
    );
  }
}
