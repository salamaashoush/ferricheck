//! ferricheck as an OIDC issuer for its own secret stores: it
//! publishes a discovery document and its signing keys at its public URL,
//! and signs a short-lived token for each fetch, which a store's trust
//! setup (an AWS IAM identity provider, Vault's JWT auth) exchanges for
//! access. No cloud credential is kept.

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use rsa::sha2::Sha256;
use rsa::signature::{RandomizedSigner, SignatureEncoding};
use rsa::traits::PublicKeyParts;
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde_json::{Value, json};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::crypto::Purpose;
use crate::extract::Json;
use crate::state::AppState;

/// How long a store token is good for: one fetch.
const TOKEN_SECONDS: i64 = 300;

pub fn router() -> Router<AppState> {
  Router::new()
    .route("/.well-known/openid-configuration", get(discovery))
    .route("/.well-known/jwks.json", get(jwks))
}

/// The issuer: the public URL without a trailing slash.
#[must_use]
pub fn issuer(state: &AppState) -> String {
  state.config.public_url.as_str().trim_end_matches('/').to_owned()
}

/// The subject a store's token carries, what its trust setup names.
#[must_use]
pub fn subject(org: Uuid, store: Uuid) -> String {
  format!("org:{org}:store:{store}")
}

async fn discovery(State(state): State<AppState>) -> Json<Value> {
  let issuer = issuer(&state);
  Json(json!({
    "issuer": issuer,
    "jwks_uri": format!("{issuer}/.well-known/jwks.json"),
    "response_types_supported": ["id_token"],
    "subject_types_supported": ["public"],
    "id_token_signing_alg_values_supported": ["RS256"],
    "claims_supported": ["sub", "aud", "iss", "iat", "exp", "nbf"],
  }))
}

async fn jwks(State(state): State<AppState>) -> Result<Json<Value>, crate::error::ApiError> {
  let keys: Vec<Value> = sqlx::query_scalar!("SELECT public_jwk FROM issuer_keys ORDER BY id")
    .fetch_all(&state.db)
    .await?;
  Ok(Json(json!({ "keys": keys })))
}

/// The signing key, loaded or made once per process.
pub struct Issuer {
  key: OnceCell<(Uuid, RsaPrivateKey)>,
}

impl Default for Issuer {
  fn default() -> Self {
    Self { key: OnceCell::new() }
  }
}

impl Issuer {
  async fn key(&self, state: &AppState) -> anyhow::Result<&(Uuid, RsaPrivateKey)> {
    self
      .key
      .get_or_try_init(|| async {
        let mut tx = state.db.begin().await?;
        sqlx::query_scalar!(
          r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended('issuer_keys', 0))"#
        )
        .fetch_one(&mut *tx)
        .await?;
        if let Some(row) = sqlx::query!("SELECT id, private_key FROM issuer_keys ORDER BY id DESC LIMIT 1")
          .fetch_optional(&mut *tx)
          .await?
        {
          let der = state.crypto.open(Purpose::IssuerKey, &row.private_key)?;
          return Ok((row.id, RsaPrivateKey::from_pkcs8_der(&der)?));
        }
        let key = tokio::task::spawn_blocking(|| RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048)).await??;
        let id = Uuid::now_v7();
        let public = RsaPublicKey::from(&key);
        let jwk = json!({
          "kty": "RSA",
          "use": "sig",
          "alg": "RS256",
          "kid": id.to_string(),
          "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),
          "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
        });
        let der = key.to_pkcs8_der()?;
        sqlx::query!(
          "INSERT INTO issuer_keys (id, private_key, public_jwk) VALUES ($1, $2, $3)",
          id,
          state.crypto.seal(Purpose::IssuerKey, der.as_bytes())?,
          jwk,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((id, key))
      })
      .await
  }

  /// A token for `org`'s store `store`, for `audience`.
  pub async fn token(&self, state: &AppState, org: Uuid, store: Uuid, audience: &str) -> anyhow::Result<String> {
    let (kid, key) = self.key(state).await?;
    let now = chrono::Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "typ": "JWT", "kid": kid.to_string() });
    let claims = json!({
      "iss": issuer(state),
      "sub": subject(org, store),
      "aud": audience,
      "iat": now,
      "nbf": now - 30,
      "exp": now + TOKEN_SECONDS,
      "jti": Uuid::now_v7().to_string(),
    });
    let input = format!(
      "{}.{}",
      URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header)?),
      URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims)?)
    );
    // Blinded: without a random source the private-key operation's timing
    // follows the key (RUSTSEC-2023-0071).
    let signature = SigningKey::<Sha256>::new(key.clone()).sign_with_rng(&mut rsa::rand_core::OsRng, input.as_bytes());
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes())))
  }
}
