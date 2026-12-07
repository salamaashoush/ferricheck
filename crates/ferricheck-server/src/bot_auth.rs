//! Server-side Web Bot Auth (RFC 9421) key lifecycle management (`KeyRing`)
//! and `/.well-known/http-message-signatures-directory` renderer.

use std::fmt;

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use ferricheck_core::bot_auth::{
  BotAuthError, BotAuthSignerConfig, DEFAULT_SIGNATURE_LABEL, DIRECTORY_CONTENT_TYPE, DIRECTORY_SIGNATURE_TAG,
  HEADER_SIGNATURE, HEADER_SIGNATURE_INPUT, PublicJwk, SigningKeyState, VerifiedSignature, content_digest_sha256,
  decode_seed, generate_nonce, sign_components, verify_message_signature,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;

/// Standard well-known path for the Web Bot Auth public key directory.
pub const DIRECTORY_PATH: &str = "/.well-known/http-message-signatures-directory";
/// `Cache-Control` directive returned on directory responses.
pub const DIRECTORY_CACHE_CONTROL: &str = "max-age=300";
/// Default overlap window for retiring keys after rotation (7 days).
pub const DEFAULT_ROTATION_GRACE_DAYS: i64 = 7;
/// Validity window for self-signed directory responses in seconds.
pub const DIRECTORY_SIGNATURE_TTL_SECS: i64 = 300;
/// HTTP header carrying the RFC 9530 SHA-256 content digest.
pub const HEADER_CONTENT_DIGEST: &str = "content-digest";

/// Relative HTTP path for a project's public RFC 9421 key directory.
#[must_use]
pub fn project_directory_path(org_slug: &str, project_slug: &str) -> String {
  format!("/orgs/{org_slug}/projects/{project_slug}{DIRECTORY_PATH}")
}

/// Errors returned by [`KeyRing`] operations and directory rendering.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum KeyRingError {
  #[error("no active signing key is configured")]
  NoActiveKey,
  #[error("signing key \"{0}\" was not found")]
  KeyNotFound(String),
  #[error("signing key \"{0}\" has been revoked")]
  KeyRevoked(String),
  #[error("invalid directory authority: {0}")]
  InvalidAuthority(String),
  #[error("bot auth signing error: {0}")]
  BotAuth(#[from] BotAuthError),
  #[error("failed to serialize directory document: {0}")]
  Serialize(String),
}

/// A managed Ed25519 signing key held inside a [`KeyRing`].
///
/// The private seed is always redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagedSigningKey {
  pub kid: String,
  pub public_jwk: PublicJwk,
  private_key_seed_b64: String,
  pub state: SigningKeyState,
  pub created_at: DateTime<Utc>,
  pub rotated_at: Option<DateTime<Utc>>,
  pub expires_at: Option<DateTime<Utc>>,
  pub revoked_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for ManagedSigningKey {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ManagedSigningKey")
      .field("kid", &self.kid)
      .field("public_jwk", &self.public_jwk)
      .field("private_key_seed_b64", &"[REDACTED]")
      .field("state", &self.state)
      .field("created_at", &self.created_at)
      .field("rotated_at", &self.rotated_at)
      .field("expires_at", &self.expires_at)
      .field("revoked_at", &self.revoked_at)
      .finish()
  }
}

impl ManagedSigningKey {
  /// Returns the safe public metadata record for API responses.
  #[must_use]
  pub fn public_record(&self) -> PublicKeyRecord {
    PublicKeyRecord {
      kid: self.kid.clone(),
      state: self.state,
      public_jwk: self.public_jwk.clone(),
      created_at: self.created_at,
      rotated_at: self.rotated_at,
      expires_at: self.expires_at,
      revoked_at: self.revoked_at,
    }
  }

  /// Builds a [`BotAuthSignerConfig`] using this key's seed.
  pub fn signer_config(
    &self,
    signature_agent: impl Into<String>,
    origins: Vec<String>,
  ) -> Result<BotAuthSignerConfig, KeyRingError> {
    if self.state == SigningKeyState::Revoked {
      return Err(KeyRingError::KeyRevoked(self.kid.clone()));
    }
    if self.private_key_seed_b64.is_empty() {
      return Err(KeyRingError::BotAuth(BotAuthError::InvalidPrivateKey(
        "signing key seed is not loaded".to_owned(),
      )));
    }
    Ok(BotAuthSignerConfig {
      origins,
      signature_agent: signature_agent.into(),
      key_id: self.kid.clone(),
      private_key_seed_b64: self.private_key_seed_b64.clone(),
      label: DEFAULT_SIGNATURE_LABEL.to_owned(),
      validity_secs: ferricheck_core::bot_auth::DEFAULT_VALIDITY_SECS,
    })
  }
}

/// Public, non-secret metadata for a managed Web Bot Auth key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicKeyRecord {
  pub kid: String,
  pub state: SigningKeyState,
  pub public_jwk: PublicJwk,
  pub created_at: DateTime<Utc>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub rotated_at: Option<DateTime<Utc>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expires_at: Option<DateTime<Utc>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub revoked_at: Option<DateTime<Utc>>,
}

/// In-memory lifecycle manager for a project's Web Bot Auth Ed25519 keys.
///
/// Enforces at most one [`SigningKeyState::Active`] key at any time, preserves
/// [`SigningKeyState::Retiring`] keys for zero-downtime overlap verification,
/// and immediately excludes [`SigningKeyState::Revoked`] keys from publication.
#[derive(Debug, Clone, Default)]
pub struct KeyRing {
  keys: Vec<ManagedSigningKey>,
}

impl KeyRing {
  /// Builds a key ring from persisted directory rows: one `Active` key (with
  /// its decrypted 32-byte Ed25519 seed) plus any non-expired `Retiring` public
  /// JWKs. Retiring private seeds are never required to render a self-signed
  /// directory.
  pub fn for_directory(
    active_seed: [u8; 32],
    active_jwk: PublicJwk,
    active_created_at: DateTime<Utc>,
    retiring: Vec<(PublicJwk, DateTime<Utc>, Option<DateTime<Utc>>)>,
  ) -> Result<Self, KeyRingError> {
    let (_, derived_jwk) = BotAuthSignerConfig::from_seed(active_seed, "https://placeholder.invalid", Vec::new());
    if derived_jwk.kid != active_jwk.kid || derived_jwk.x != active_jwk.x {
      return Err(KeyRingError::BotAuth(BotAuthError::InvalidPrivateKey(
        "active private key seed does not match stored public JWK".to_owned(),
      )));
    }
    let mut keys = Vec::with_capacity(1 + retiring.len());
    keys.push(ManagedSigningKey {
      kid: active_jwk.kid.clone(),
      public_jwk: active_jwk,
      private_key_seed_b64: URL_SAFE_NO_PAD.encode(active_seed),
      state: SigningKeyState::Active,
      created_at: active_created_at,
      rotated_at: None,
      expires_at: None,
      revoked_at: None,
    });
    for (jwk, created_at, expires_at) in retiring {
      keys.push(ManagedSigningKey {
        kid: jwk.kid.clone(),
        public_jwk: jwk,
        private_key_seed_b64: String::new(),
        state: SigningKeyState::Retiring,
        created_at,
        rotated_at: None,
        expires_at,
        revoked_at: None,
      });
    }
    Ok(Self { keys })
  }

  /// Creates an empty key ring with no keys.
  #[must_use]
  pub const fn new() -> Self {
    Self { keys: Vec::new() }
  }

  /// Creates a key ring initialized with one freshly generated `Active` key.
  #[must_use]
  pub fn generate() -> Self {
    Self::with_initial_key(Utc::now())
  }

  /// Creates a key ring initialized with one freshly generated `Active` key
  /// stamped at `now`.
  #[must_use]
  pub fn with_initial_key(now: DateTime<Utc>) -> Self {
    let mut ring = Self::new();
    ring.rotate(now, TimeDelta::days(DEFAULT_ROTATION_GRACE_DAYS));
    ring
  }

  /// Rotates the ring: any currently `Active` key becomes `Retiring` with an
  /// expiration of `now + grace_period`, and a brand-new Ed25519 key becomes
  /// `Active`.
  pub fn rotate(&mut self, now: DateTime<Utc>, grace_period: TimeDelta) -> &ManagedSigningKey {
    for key in &mut self.keys {
      if key.state == SigningKeyState::Active {
        key.state = SigningKeyState::Retiring;
        key.rotated_at = Some(now);
        key.expires_at = Some(now + grace_period);
      }
    }
    let (cfg, public_jwk) = BotAuthSignerConfig::generate("https://placeholder.invalid", Vec::new());
    self.keys.push(ManagedSigningKey {
      kid: public_jwk.kid.clone(),
      public_jwk,
      private_key_seed_b64: cfg.private_key_seed_b64,
      state: SigningKeyState::Active,
      created_at: now,
      rotated_at: None,
      expires_at: None,
      revoked_at: None,
    });
    // The new key was just pushed at the end of `self.keys`.
    &self.keys[self.keys.len() - 1]
  }

  /// Immediately revokes the key identified by `kid`, excluding it from the
  /// public directory on the very next render.
  pub fn revoke(&mut self, kid: &str, now: DateTime<Utc>) -> Result<(), KeyRingError> {
    let key = self
      .keys
      .iter_mut()
      .find(|key| key.kid == kid)
      .ok_or_else(|| KeyRingError::KeyNotFound(kid.to_owned()))?;
    key.state = SigningKeyState::Revoked;
    key.revoked_at = Some(now);
    Ok(())
  }

  /// Transitions any `Retiring` keys whose `expires_at <= now` to `Revoked`.
  /// Returns the number of expired keys transitioned.
  pub fn expire_retiring(&mut self, now: DateTime<Utc>) -> usize {
    let mut expired = 0;
    for key in &mut self.keys {
      if key.state == SigningKeyState::Retiring
        && let Some(expires_at) = key.expires_at
        && expires_at <= now
      {
        key.state = SigningKeyState::Revoked;
        key.revoked_at = Some(now);
        expired += 1;
      }
    }
    expired
  }

  /// Returns the currently `Active` signing key, if one exists.
  #[must_use]
  pub fn active_key(&self) -> Option<&ManagedSigningKey> {
    self.keys.iter().find(|key| key.state == SigningKeyState::Active)
  }

  /// Looks up a managed key by `kid`.
  #[must_use]
  pub fn get_key(&self, kid: &str) -> Option<&ManagedSigningKey> {
    self.keys.iter().find(|key| key.kid == kid)
  }

  /// Returns the public JWKs published by the directory: strictly `Active`
  /// and `Retiring` keys, never `Revoked` keys.
  #[must_use]
  pub fn published_jwks(&self) -> Vec<PublicJwk> {
    self
      .keys
      .iter()
      .filter(|key| key.state.is_published())
      .map(|key| key.public_jwk.clone())
      .collect()
  }

  /// Returns non-secret metadata for every key in the ring.
  #[must_use]
  pub fn public_keys(&self) -> Vec<PublicKeyRecord> {
    self.keys.iter().map(ManagedSigningKey::public_record).collect()
  }

  /// Builds a [`BotAuthSignerConfig`] using the currently `Active` key.
  pub fn signer_config(
    &self,
    signature_agent: impl Into<String>,
    origins: Vec<String>,
  ) -> Result<BotAuthSignerConfig, KeyRingError> {
    let active = self.active_key().ok_or(KeyRingError::NoActiveKey)?;
    active.signer_config(signature_agent, origins)
  }

  /// Builds a [`BotAuthSignerConfig`] for a specific non-revoked `kid` (useful
  /// for verifying in-flight `Retiring` key overlap during rotation).
  pub fn signer_config_for_kid(
    &self,
    kid: &str,
    signature_agent: impl Into<String>,
    origins: Vec<String>,
  ) -> Result<BotAuthSignerConfig, KeyRingError> {
    let key = self
      .get_key(kid)
      .ok_or_else(|| KeyRingError::KeyNotFound(kid.to_owned()))?;
    key.signer_config(signature_agent, origins)
  }
}

/// JSON payload published at `/.well-known/http-message-signatures-directory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DirectoryDocument {
  pub keys: Vec<PublicJwk>,
}

/// Rendered HTTP response for `/.well-known/http-message-signatures-directory`,
/// self-signed with the ring's active Ed25519 key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedDirectory {
  pub content_type: &'static str,
  pub cache_control: &'static str,
  pub content_digest: String,
  pub signature_input: String,
  pub signature: String,
  pub body: String,
}

impl RenderedDirectory {
  /// Converts this rendered directory into an Axum HTTP `200 OK` response with
  /// `Content-Type`, `Cache-Control: max-age=300`, `Content-Digest`,
  /// `Signature-Input`, and `Signature` headers.
  #[must_use]
  pub fn into_response(self) -> Response {
    let mut response = (StatusCode::OK, self.body).into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(self.content_type));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(self.cache_control));
    if let Ok(value) = HeaderValue::from_str(&self.content_digest) {
      headers.insert(HeaderName::from_static(HEADER_CONTENT_DIGEST), value);
    }
    if let Ok(value) = HeaderValue::from_str(&self.signature_input) {
      headers.insert(HeaderName::from_static(HEADER_SIGNATURE_INPUT), value);
    }
    if let Ok(value) = HeaderValue::from_str(&self.signature) {
      headers.insert(HeaderName::from_static(HEADER_SIGNATURE), value);
    }
    response
  }
}

/// Renders and self-signs `/.well-known/http-message-signatures-directory`
/// using the active key in `ring`.
pub fn render_directory(
  ring: &KeyRing,
  authority: &str,
  now: DateTime<Utc>,
) -> Result<RenderedDirectory, KeyRingError> {
  let nonce = generate_nonce();
  render_directory_at(ring, authority, now, &nonce)
}

/// Deterministic variant of [`render_directory`] accepting an explicit `nonce`.
pub fn render_directory_at(
  ring: &KeyRing,
  authority: &str,
  now: DateTime<Utc>,
  nonce: &str,
) -> Result<RenderedDirectory, KeyRingError> {
  let authority = authority.trim().to_ascii_lowercase();
  if authority.is_empty() || authority.contains(char::is_whitespace) {
    return Err(KeyRingError::InvalidAuthority(
      "authority must be a non-empty host[:port] without whitespace".to_owned(),
    ));
  }
  let active = ring.active_key().ok_or(KeyRingError::NoActiveKey)?;
  let doc = DirectoryDocument {
    keys: ring.published_jwks(),
  };
  let body = serde_json::to_string(&doc).map_err(|e| KeyRingError::Serialize(e.to_string()))?;
  let content_digest = content_digest_sha256(body.as_bytes());

  let seed = decode_seed(&active.private_key_seed_b64)?;
  let created = now.timestamp();
  let expires = created.saturating_add(DIRECTORY_SIGNATURE_TTL_SECS);
  let components = [
    ("@authority", authority.as_str()),
    (HEADER_CONTENT_DIGEST, content_digest.as_str()),
  ];
  let (signature_input, signature) = sign_components(
    &seed,
    &active.kid,
    DEFAULT_SIGNATURE_LABEL,
    &components,
    DIRECTORY_SIGNATURE_TAG,
    created,
    expires,
    nonce,
  )?;

  Ok(RenderedDirectory {
    content_type: DIRECTORY_CONTENT_TYPE,
    cache_control: DIRECTORY_CACHE_CONTROL,
    content_digest,
    signature_input,
    signature,
    body,
  })
}

/// Independently parses and verifies a [`RenderedDirectory`] response,
/// checking both the SHA-256 `Content-Digest` and the self-signed RFC 9421
/// directory signature against the published JWKs.
pub fn verify_directory_response(
  rendered: &RenderedDirectory,
  authority: &str,
  now_unix: i64,
) -> Result<(DirectoryDocument, VerifiedSignature), BotAuthError> {
  let expected_digest = content_digest_sha256(rendered.body.as_bytes());
  if rendered.content_digest != expected_digest {
    return Err(BotAuthError::VerificationFailed);
  }
  let doc: DirectoryDocument = serde_json::from_str(&rendered.body)
    .map_err(|e| BotAuthError::InvalidPublicJwk(format!("invalid directory JSON: {e}")))?;
  let normalized_authority = authority.trim().to_ascii_lowercase();
  let required = ["@authority", HEADER_CONTENT_DIGEST];
  let verified = verify_message_signature(
    &rendered.signature_input,
    &rendered.signature,
    DIRECTORY_SIGNATURE_TAG,
    &required,
    |component| match component {
      "@authority" => Some(normalized_authority.clone()),
      HEADER_CONTENT_DIGEST => Some(rendered.content_digest.clone()),
      _ => None,
    },
    &doc.keys,
    now_unix,
  )?;
  Ok((doc, verified))
}

#[cfg(test)]
mod tests {
  use ferricheck_core::bot_auth::{
    BotAuthError, WEB_BOT_AUTH_TAG, sign_request_at, sign_request_if_allowed, verify_request_signature,
  };
  use url::Url;

  use super::*;

  #[test]
  fn key_generation_directory_serialization_and_independent_verification() {
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let ring = KeyRing::with_initial_key(now);
    let authority = "monitor.ferricheck.example";
    let agent_url = format!("https://{authority}{DIRECTORY_PATH}");

    let rendered = render_directory_at(&ring, authority, now, "dir-nonce-1").unwrap();
    assert_eq!(rendered.content_type, DIRECTORY_CONTENT_TYPE);
    assert_eq!(rendered.cache_control, "max-age=300");

    // Verify self-signed directory response independently.
    let (doc, dir_sig) = verify_directory_response(&rendered, authority, now.timestamp() + 10).unwrap();
    assert_eq!(doc.keys.len(), 1);
    let jwk = &doc.keys[0];
    assert_eq!(jwk.kty, "OKP");
    assert_eq!(jwk.crv, "Ed25519");
    assert_eq!(jwk.key_use, "sig");
    assert_eq!(jwk.alg, "EdDSA");
    assert_eq!(jwk.kid, jwk.thumbprint());
    assert_eq!(dir_sig.key_id, jwk.kid);
    assert_eq!(dir_sig.tag, DIRECTORY_SIGNATURE_TAG);

    // Check Axum HTTP response carries required headers.
    let http_resp = rendered.clone().into_response();
    assert_eq!(http_resp.status(), StatusCode::OK);
    assert_eq!(
      http_resp.headers().get(CACHE_CONTROL).and_then(|v| v.to_str().ok()),
      Some("max-age=300")
    );
    assert_eq!(
      http_resp.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()),
      Some(DIRECTORY_CONTENT_TYPE)
    );
    assert!(http_resp.headers().contains_key(HEADER_SIGNATURE_INPUT));
    assert!(http_resp.headers().contains_key(HEADER_SIGNATURE));

    // Sign an outbound request to an allowlisted origin and verify against the published directory keys.
    let target = Url::parse("https://app.customer.example/login").unwrap();
    let signer = ring
      .signer_config(&agent_url, vec!["https://app.customer.example".to_owned()])
      .unwrap();
    let headers = sign_request_at(&signer, &target, now.timestamp(), "req-nonce-1").unwrap();

    let verified = verify_request_signature(
      &target,
      &headers.signature_agent,
      &headers.signature_input,
      &headers.signature,
      &doc.keys,
      now.timestamp() + 5,
    )
    .unwrap();
    assert_eq!(verified.key_id, jwk.kid);
    assert_eq!(verified.tag, WEB_BOT_AUTH_TAG);

    // Tampering with directory body fails self-signature verification.
    let mut tampered = rendered;
    tampered.body.push(' ');
    assert!(matches!(
      verify_directory_response(&tampered, authority, now.timestamp() + 10),
      Err(BotAuthError::VerificationFailed)
    ));
  }

  #[test]
  fn rotation_overlap_verifies_both_active_and_retiring_until_revoked() {
    let t0 = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let mut ring = KeyRing::with_initial_key(t0);
    let authority = "monitor.ferricheck.example";
    let agent_url = format!("https://{authority}{DIRECTORY_PATH}");
    let origins = vec!["https://app.customer.example".to_owned()];
    let target = Url::parse("https://app.customer.example/api/health").unwrap();

    let key1_kid = ring.active_key().unwrap().kid.clone();
    let key1_signer = ring.signer_config(&agent_url, origins.clone()).unwrap();
    let req_signed_by_key1 = sign_request_at(&key1_signer, &target, t0.timestamp(), "nonce-k1").unwrap();

    // Rotate: key1 -> Retiring, key2 -> Active.
    let t1 = t0 + TimeDelta::seconds(60);
    let key2_kid = ring.rotate(t1, TimeDelta::days(7)).kid.clone();
    assert_ne!(key1_kid, key2_kid);
    assert_eq!(ring.get_key(&key1_kid).unwrap().state, SigningKeyState::Retiring);
    assert_eq!(ring.get_key(&key2_kid).unwrap().state, SigningKeyState::Active);

    let key2_signer = ring.signer_config(&agent_url, origins).unwrap();
    let req_signed_by_key2 = sign_request_at(&key2_signer, &target, t1.timestamp(), "nonce-k2").unwrap();

    // Directory publishes BOTH Active and Retiring keys and is self-signed by Active (key2).
    let dir_overlap = render_directory_at(&ring, authority, t1, "dir-overlap").unwrap();
    let (overlap_doc, overlap_dir_sig) =
      verify_directory_response(&dir_overlap, authority, t1.timestamp() + 5).unwrap();
    assert_eq!(overlap_doc.keys.len(), 2);
    assert_eq!(overlap_dir_sig.key_id, key2_kid);

    // Requests signed by BOTH key1 (Retiring) and key2 (Active) verify cleanly during overlap.
    let v1 = verify_request_signature(
      &target,
      &req_signed_by_key1.signature_agent,
      &req_signed_by_key1.signature_input,
      &req_signed_by_key1.signature,
      &overlap_doc.keys,
      t1.timestamp() + 5,
    )
    .unwrap();
    assert_eq!(v1.key_id, key1_kid);

    let v2 = verify_request_signature(
      &target,
      &req_signed_by_key2.signature_agent,
      &req_signed_by_key2.signature_input,
      &req_signed_by_key2.signature,
      &overlap_doc.keys,
      t1.timestamp() + 5,
    )
    .unwrap();
    assert_eq!(v2.key_id, key2_kid);

    // Revoke key1: immediately excluded from directory and rejected by verifier.
    let t2 = t1 + TimeDelta::seconds(30);
    ring.revoke(&key1_kid, t2).unwrap();
    assert_eq!(ring.get_key(&key1_kid).unwrap().state, SigningKeyState::Revoked);

    let dir_after_revoke = render_directory_at(&ring, authority, t2, "dir-revoked").unwrap();
    let (revoked_doc, _) = verify_directory_response(&dir_after_revoke, authority, t2.timestamp() + 5).unwrap();
    assert_eq!(revoked_doc.keys.len(), 1);
    assert_eq!(revoked_doc.keys[0].kid, key2_kid);

    // key1 request is immediately rejected as UnknownKey.
    assert!(matches!(
      verify_request_signature(
        &target,
        &req_signed_by_key1.signature_agent,
        &req_signed_by_key1.signature_input,
        &req_signed_by_key1.signature,
        &revoked_doc.keys,
        t2.timestamp() + 5,
      ),
      Err(BotAuthError::UnknownKey(ref kid)) if kid == &key1_kid
    ));

    // key2 request still verifies cleanly.
    assert!(
      verify_request_signature(
        &target,
        &req_signed_by_key2.signature_agent,
        &req_signed_by_key2.signature_input,
        &req_signed_by_key2.signature,
        &revoked_doc.keys,
        t2.timestamp() + 5,
      )
      .is_ok()
    );
  }

  #[test]
  fn non_allowlisted_third_party_origin_receives_zero_signature_headers() {
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let ring = KeyRing::with_initial_key(now);
    let signer = ring
      .signer_config(
        "https://monitor.ferricheck.example/.well-known/http-message-signatures-directory",
        vec!["https://app.customer.example".to_owned()],
      )
      .unwrap();

    let third_party = Url::parse("https://analytics.third-party.example/collect").unwrap();
    assert_eq!(sign_request_if_allowed(&signer, &third_party).unwrap(), None);

    // Verify Debug output never exposes private key seed.
    let ring_debug = format!("{ring:?}");
    assert!(ring_debug.contains("[REDACTED]"));
    assert!(!ring_debug.contains(&signer.private_key_seed_b64));
  }

  #[test]
  fn expire_retiring_transitions_expired_keys_to_revoked() {
    let t0 = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let mut ring = KeyRing::with_initial_key(t0);
    let old_kid = ring.active_key().unwrap().kid.clone();
    ring.rotate(t0 + TimeDelta::seconds(10), TimeDelta::seconds(120));

    assert_eq!(ring.expire_retiring(t0 + TimeDelta::seconds(100)), 0);
    assert_eq!(ring.published_jwks().len(), 2);

    assert_eq!(ring.expire_retiring(t0 + TimeDelta::seconds(130)), 1);
    assert_eq!(ring.get_key(&old_kid).unwrap().state, SigningKeyState::Revoked);
    assert_eq!(ring.published_jwks().len(), 1);
  }
}
