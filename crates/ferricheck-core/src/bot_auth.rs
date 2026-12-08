//! Web Bot Auth (RFC 9421) Ed25519 HTTP message signing and independent
//! verification, plus RFC 7638 JWK thumbprint and key-lifecycle types.

use std::collections::BTreeMap;
use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::Utc;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use url::Url;

/// Default RFC 8941 dictionary label for outbound Web Bot Auth signatures.
pub const DEFAULT_SIGNATURE_LABEL: &str = "sig1";
/// Default signature validity window in seconds (5 minutes).
pub const DEFAULT_VALIDITY_SECS: u64 = 300;
/// Maximum permitted signature validity window in seconds (15 minutes).
pub const MAX_VALIDITY_SECS: u64 = 900;
/// Allowed clock skew when verifying `created` and `expires` timestamps.
pub const MAX_CLOCK_SKEW_SECS: i64 = 60;

/// RFC 9421 `alg` identifier for Ed25519.
pub const SIGNATURE_ALG_ED25519: &str = "ed25519";
/// RFC 9421 `tag` for outbound Web Bot Auth request signatures.
pub const WEB_BOT_AUTH_TAG: &str = "web-bot-auth";
/// RFC 9421 `tag` for self-signed key directory responses.
pub const DIRECTORY_SIGNATURE_TAG: &str = "http-message-signatures-directory";
/// Media type for the public Web Bot Auth key directory.
pub const DIRECTORY_CONTENT_TYPE: &str = "application/http-message-signatures-directory+json";

/// HTTP header carrying the public key directory URI as an RFC 8941 String.
pub const HEADER_SIGNATURE_AGENT: &str = "signature-agent";
/// HTTP header carrying the RFC 9421 signature parameters.
pub const HEADER_SIGNATURE_INPUT: &str = "signature-input";
/// HTTP header carrying the RFC 9421 signature byte sequence.
pub const HEADER_SIGNATURE: &str = "signature";

/// Lifecycle state of a project Web Bot Auth signing key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SigningKeyState {
  /// Currently used to sign outbound requests and directory responses.
  Active,
  /// No longer signs new requests, but remains published for overlap verification.
  Retiring,
  /// Immediately excluded from the public key directory and rejected by verifiers.
  Revoked,
}

impl SigningKeyState {
  /// Whether keys in this state are published in the public directory.
  #[must_use]
  pub const fn is_published(self) -> bool {
    matches!(self, Self::Active | Self::Retiring)
  }

  /// Wire string representation of the key state.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Active => "active",
      Self::Retiring => "retiring",
      Self::Revoked => "revoked",
    }
  }
}

/// Public Ed25519 JSON Web Key (RFC 8037) published in the Web Bot Auth
/// directory, keyed by its RFC 7638 SHA-256 thumbprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PublicJwk {
  pub kty: String,
  pub crv: String,
  pub x: String,
  pub kid: String,
  #[serde(rename = "use")]
  pub key_use: String,
  pub alg: String,
}

impl PublicJwk {
  /// Constructs a `PublicJwk` from a 32-byte compressed Ed25519 public key.
  #[must_use]
  pub fn from_public_key_bytes(public_key: &[u8; 32]) -> Self {
    let x = URL_SAFE_NO_PAD.encode(public_key);
    let kid = jwk_thumbprint_okp_ed25519(&x);
    Self {
      kty: "OKP".to_owned(),
      crv: "Ed25519".to_owned(),
      x,
      kid,
      key_use: "sig".to_owned(),
      alg: "EdDSA".to_owned(),
    }
  }

  /// Computes the RFC 7638 SHA-256 JWK thumbprint (base64url, no padding).
  #[must_use]
  pub fn thumbprint(&self) -> String {
    jwk_thumbprint_okp_ed25519(&self.x)
  }

  /// Validates the JWK fields, thumbprint, and Ed25519 point encoding,
  /// returning a `VerifyingKey` suitable for strict signature verification.
  pub fn verifying_key(&self) -> Result<VerifyingKey, BotAuthError> {
    if self.kty != "OKP" {
      return Err(BotAuthError::InvalidPublicJwk(format!(
        "expected kty \"OKP\", got \"{}\"",
        self.kty
      )));
    }
    if self.crv != "Ed25519" {
      return Err(BotAuthError::InvalidPublicJwk(format!(
        "expected crv \"Ed25519\", got \"{}\"",
        self.crv
      )));
    }
    if !self.key_use.is_empty() && self.key_use != "sig" {
      return Err(BotAuthError::InvalidPublicJwk(format!(
        "expected use \"sig\", got \"{}\"",
        self.key_use
      )));
    }
    if !self.alg.is_empty() && self.alg != "EdDSA" {
      return Err(BotAuthError::InvalidPublicJwk(format!(
        "expected alg \"EdDSA\", got \"{}\"",
        self.alg
      )));
    }
    let decoded = URL_SAFE_NO_PAD
      .decode(&self.x)
      .map_err(|e| BotAuthError::InvalidPublicJwk(format!("invalid base64url x: {e}")))?;
    let bytes: [u8; 32] = decoded
      .try_into()
      .map_err(|_| BotAuthError::InvalidPublicJwk("Ed25519 public key x must be 32 bytes".to_owned()))?;
    let expected_kid = self.thumbprint();
    if self.kid != expected_kid {
      return Err(BotAuthError::InvalidPublicJwk(format!(
        "kid \"{}\" does not match RFC 7638 thumbprint \"{expected_kid}\"",
        self.kid
      )));
    }
    VerifyingKey::from_bytes(&bytes)
      .map_err(|e| BotAuthError::InvalidPublicJwk(format!("invalid Ed25519 public key: {e}")))
  }
}

/// Computes the RFC 7638 Section 3.2 SHA-256 thumbprint for an Ed25519 OKP JWK.
#[must_use]
pub fn jwk_thumbprint_okp_ed25519(x_b64url: &str) -> String {
  // RFC 8037 Section 2 required members for OKP in lexicographical order
  // with no insignificant whitespace: crv, kty, x.
  let canonical = format!(r#"{{"crv":"Ed25519","kty":"OKP","x":"{x_b64url}"}}"#);
  let digest = Sha256::digest(canonical.as_bytes());
  URL_SAFE_NO_PAD.encode(digest)
}

/// Runtime signer configuration carried to a runner for outbound RFC 9421
/// Web Bot Auth signing.
///
/// The private seed is always redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BotAuthSignerConfig {
  /// Origins or host patterns permitted to receive signatures.
  /// Empty signs nothing (fail-closed).
  pub origins: Vec<String>,
  /// Public directory URL advertised in the `Signature-Agent` header.
  pub signature_agent: String,
  /// RFC 7638 JWK thumbprint (`kid`) identifying the signing key.
  pub key_id: String,
  /// Base64url-encoded (no padding) 32-byte Ed25519 private seed.
  pub private_key_seed_b64: String,
  /// RFC 8941 signature dictionary label (defaults to `"sig1"`).
  #[serde(default = "default_label")]
  pub label: String,
  /// Signature validity window in seconds (defaults to 300, max 900).
  #[serde(default = "default_validity_secs")]
  pub validity_secs: u64,
}

fn default_label() -> String {
  DEFAULT_SIGNATURE_LABEL.to_owned()
}

const fn default_validity_secs() -> u64 {
  DEFAULT_VALIDITY_SECS
}

impl fmt::Debug for BotAuthSignerConfig {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("BotAuthSignerConfig")
      .field("origins", &self.origins)
      .field("signature_agent", &self.signature_agent)
      .field("key_id", &self.key_id)
      .field("private_key_seed_b64", &"[REDACTED]")
      .field("label", &self.label)
      .field("validity_secs", &self.validity_secs)
      .finish()
  }
}

impl BotAuthSignerConfig {
  /// Generates a fresh Ed25519 keypair and returns `(config, public_jwk)`.
  #[must_use]
  pub fn generate(signature_agent: impl Into<String>, origins: Vec<String>) -> (Self, PublicJwk) {
    let seed: [u8; 32] = rand::rng().random();
    Self::from_seed(seed, signature_agent, origins)
  }

  /// Builds a signer configuration and matching `PublicJwk` from a 32-byte Ed25519 seed.
  #[must_use]
  pub fn from_seed(seed: [u8; 32], signature_agent: impl Into<String>, origins: Vec<String>) -> (Self, PublicJwk) {
    let signing_key = SigningKey::from_bytes(&seed);
    let public_jwk = PublicJwk::from_public_key_bytes(signing_key.verifying_key().as_bytes());
    let config = Self {
      origins,
      signature_agent: signature_agent.into(),
      key_id: public_jwk.kid.clone(),
      private_key_seed_b64: URL_SAFE_NO_PAD.encode(seed),
      label: DEFAULT_SIGNATURE_LABEL.to_owned(),
      validity_secs: DEFAULT_VALIDITY_SECS,
    };
    (config, public_jwk)
  }

  /// Derives the public JWK corresponding to this signer's private seed.
  pub fn public_jwk(&self) -> Result<PublicJwk, BotAuthError> {
    let seed = decode_seed(&self.private_key_seed_b64)?;
    let signing_key = SigningKey::from_bytes(&seed);
    Ok(PublicJwk::from_public_key_bytes(signing_key.verifying_key().as_bytes()))
  }

  /// Validates the configuration fields and checks that `key_id` matches the seed.
  pub fn validate(&self) -> Result<(), BotAuthError> {
    if !is_valid_sfv_key(&self.label) {
      return Err(BotAuthError::InvalidConfig(format!(
        "invalid RFC 8941 signature label \"{}\"",
        self.label
      )));
    }
    if self.validity_secs == 0 || self.validity_secs > MAX_VALIDITY_SECS {
      return Err(BotAuthError::InvalidConfig(format!(
        "validity_secs must be between 1 and {MAX_VALIDITY_SECS}, got {}",
        self.validity_secs
      )));
    }
    let agent_url = Url::parse(&self.signature_agent)
      .map_err(|e| BotAuthError::InvalidConfig(format!("invalid signature_agent URL: {e}")))?;
    if !matches!(agent_url.scheme(), "https" | "http") || agent_url.host_str().is_none() {
      return Err(BotAuthError::InvalidConfig(
        "signature_agent must be an http(s) URL with a host".to_owned(),
      ));
    }
    let jwk = self.public_jwk()?;
    if self.key_id != jwk.kid {
      return Err(BotAuthError::InvalidConfig(format!(
        "key_id \"{}\" does not match derived RFC 7638 thumbprint \"{}\"",
        self.key_id, jwk.kid
      )));
    }
    Ok(())
  }

  /// Returns `true` iff `url` matches at least one entry in `self.origins`.
  /// Always returns `false` when `self.origins` is empty (fail-closed).
  #[must_use]
  pub fn allows_url(&self, url: &Url) -> bool {
    if self.origins.is_empty() {
      return false;
    }
    self.origins.iter().any(|pattern| origin_matches(pattern, url))
  }
}

/// Headers produced by RFC 9421 Web Bot Auth request signing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedHeaders {
  /// Value for `Signature-Agent` (RFC 8941 quoted String).
  pub signature_agent: String,
  /// Value for `Signature-Input`.
  pub signature_input: String,
  /// Value for `Signature`.
  pub signature: String,
}

/// Metadata returned after a signature passes full RFC 9421 verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSignature {
  pub label: String,
  pub key_id: String,
  pub created: i64,
  pub expires: i64,
  pub nonce: String,
  pub tag: String,
  pub covered_components: Vec<String>,
}

/// Errors returned while signing or verifying RFC 9421 Web Bot Auth messages.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BotAuthError {
  #[error("invalid bot auth configuration: {0}")]
  InvalidConfig(String),
  #[error("invalid private key seed: {0}")]
  InvalidPrivateKey(String),
  #[error("invalid public JWK: {0}")]
  InvalidPublicJwk(String),
  #[error("target origin {0} is not in the bot auth allowlist")]
  OriginNotAllowed(String),
  #[error("invalid target URL: {0}")]
  InvalidUrl(String),
  #[error("invalid RFC 8941 structured field: {0}")]
  InvalidStructuredField(String),
  #[error("missing required covered component \"{0}\"")]
  MissingCoveredComponent(String),
  #[error("missing or unsupported signature parameter: {0}")]
  InvalidParameter(String),
  #[error("signature expired or not yet valid: {0}")]
  InvalidTimestamp(String),
  #[error("unknown signing key \"{0}\"")]
  UnknownKey(String),
  #[error("Ed25519 signature verification failed")]
  VerificationFailed,
}

/// Decodes a base64url (no padding) 32-byte Ed25519 private seed.
pub fn decode_seed(seed_b64: &str) -> Result<[u8; 32], BotAuthError> {
  let bytes = URL_SAFE_NO_PAD
    .decode(seed_b64)
    .map_err(|e| BotAuthError::InvalidPrivateKey(format!("invalid base64url: {e}")))?;
  bytes
    .try_into()
    .map_err(|_| BotAuthError::InvalidPrivateKey("Ed25519 seed must be exactly 32 bytes".to_owned()))
}

/// Generates a random 16-byte nonce encoded as base64url (no padding).
#[must_use]
pub fn generate_nonce() -> String {
  let bytes: [u8; 16] = rand::rng().random();
  URL_SAFE_NO_PAD.encode(bytes)
}

/// Computes an RFC 9530 `Content-Digest` header value using SHA-256.
#[must_use]
pub fn content_digest_sha256(body: &[u8]) -> String {
  let digest = Sha256::digest(body);
  format!("sha-256=:{}:", STANDARD.encode(digest))
}

/// Extracts the canonical RFC 9421 `@authority` derived component from `url`:
/// lowercase host plus `:port` only when the port is non-default for the scheme.
pub fn extract_authority(url: &Url) -> Result<String, BotAuthError> {
  if !matches!(url.scheme(), "http" | "https") {
    return Err(BotAuthError::InvalidUrl(format!(
      "unsupported scheme \"{}\"",
      url.scheme()
    )));
  }
  let host = url
    .host_str()
    .ok_or_else(|| BotAuthError::InvalidUrl("URL has no host".to_owned()))?
    .to_ascii_lowercase();
  let default_port = if url.scheme() == "https" { 443 } else { 80 };
  match url.port() {
    Some(port) if port != default_port => Ok(format!("{host}:{port}")),
    _ => Ok(host),
  }
}

/// Formats an ASCII string as an RFC 8941 String (`"..."`).
pub fn format_sfv_string(value: &str) -> Result<String, BotAuthError> {
  let mut out = String::with_capacity(value.len() + 2);
  out.push('"');
  for ch in value.chars() {
    if !matches!(ch, '\x20'..='\x7E') {
      return Err(BotAuthError::InvalidStructuredField(
        "RFC 8941 String must contain only printable ASCII".to_owned(),
      ));
    }
    if ch == '\\' || ch == '"' {
      out.push('\\');
    }
    out.push(ch);
  }
  out.push('"');
  Ok(out)
}

/// Signs an outbound HTTP request to `url` with RFC 9421 Web Bot Auth headers.
///
/// Strictly refuses to sign any URL whose origin/host is not permitted by
/// `config.origins`, returning [`BotAuthError::OriginNotAllowed`].
pub fn sign_request(config: &BotAuthSignerConfig, url: &Url) -> Result<SignedHeaders, BotAuthError> {
  let now = Utc::now().timestamp();
  let nonce = generate_nonce();
  sign_request_at(config, url, now, &nonce)
}

/// Signs an outbound HTTP request if and only if `url` is allowed by `config.origins`.
/// Returns `Ok(None)` without signing when `url` is outside the allowlist.
pub fn sign_request_if_allowed(config: &BotAuthSignerConfig, url: &Url) -> Result<Option<SignedHeaders>, BotAuthError> {
  if !config.allows_url(url) {
    return Ok(None);
  }
  sign_request(config, url).map(Some)
}

/// Deterministic variant of [`sign_request`] taking explicit `created` timestamp
/// and `nonce` values.
pub fn sign_request_at(
  config: &BotAuthSignerConfig,
  url: &Url,
  created: i64,
  nonce: &str,
) -> Result<SignedHeaders, BotAuthError> {
  if !config.allows_url(url) {
    return Err(BotAuthError::OriginNotAllowed(url.origin().ascii_serialization()));
  }
  config.validate()?;
  let authority = extract_authority(url)?;
  let signature_agent = format_sfv_string(&config.signature_agent)?;
  let seed = decode_seed(&config.private_key_seed_b64)?;
  let validity = i64::try_from(config.validity_secs)
    .map_err(|_| BotAuthError::InvalidConfig("validity_secs overflows i64".to_owned()))?;
  let expires = created
    .checked_add(validity)
    .ok_or_else(|| BotAuthError::InvalidTimestamp("signature expiration overflow".to_owned()))?;

  let components = [
    ("@authority", authority.as_str()),
    ("signature-agent", signature_agent.as_str()),
  ];
  let (signature_input, signature) = sign_components(
    &seed,
    &config.key_id,
    &config.label,
    &components,
    WEB_BOT_AUTH_TAG,
    created,
    expires,
    nonce,
  )?;

  Ok(SignedHeaders {
    signature_agent,
    signature_input,
    signature,
  })
}

/// Signs an arbitrary ordered list of RFC 9421 components using Ed25519.
///
/// Returns `(signature_input, signature)` header values.
#[expect(
  clippy::too_many_arguments,
  reason = "RFC 9421 signing takes each distinct signature parameter explicitly"
)]
pub fn sign_components(
  seed: &[u8; 32],
  key_id: &str,
  label: &str,
  components: &[(&str, &str)],
  tag: &str,
  created: i64,
  expires: i64,
  nonce: &str,
) -> Result<(String, String), BotAuthError> {
  if !is_valid_sfv_key(label) {
    return Err(BotAuthError::InvalidStructuredField(format!(
      "invalid signature label \"{label}\""
    )));
  }
  if components.is_empty() {
    return Err(BotAuthError::InvalidConfig(
      "at least one covered component is required".to_owned(),
    ));
  }
  if expires <= created {
    return Err(BotAuthError::InvalidTimestamp(
      "expires must be greater than created".to_owned(),
    ));
  }
  if nonce.is_empty() {
    return Err(BotAuthError::InvalidParameter("nonce must be non-empty".to_owned()));
  }

  let covered_list = components
    .iter()
    .map(|(name, _)| format_sfv_string(name))
    .collect::<Result<Vec<_>, _>>()?
    .join(" ");
  let kid_sfv = format_sfv_string(key_id)?;
  let nonce_sfv = format_sfv_string(nonce)?;
  let alg_sfv = format_sfv_string(SIGNATURE_ALG_ED25519)?;
  let tag_sfv = format_sfv_string(tag)?;

  let signature_params = format!(
    "({covered_list});created={created};expires={expires};keyid={kid_sfv};nonce={nonce_sfv};alg={alg_sfv};tag={tag_sfv}"
  );

  let base = build_signature_base(components, &signature_params)?;
  let signing_key = SigningKey::from_bytes(seed);
  let sig = signing_key.sign(base.as_bytes());

  let signature_input = format!("{label}={signature_params}");
  let signature = format!("{label}=:{}:", STANDARD.encode(sig.to_bytes()));
  Ok((signature_input, signature))
}

/// Independently verifies an RFC 9421 Web Bot Auth request signature against a
/// set of trusted [`PublicJwk`]s.
pub fn verify_request_signature(
  url: &Url,
  signature_agent: &str,
  signature_input: &str,
  signature: &str,
  keys: &[PublicJwk],
  now_unix: i64,
) -> Result<VerifiedSignature, BotAuthError> {
  let authority = extract_authority(url)?;
  let required = ["@authority", "signature-agent"];
  verify_message_signature(
    signature_input,
    signature,
    WEB_BOT_AUTH_TAG,
    &required,
    |component| match component {
      "@authority" => Some(authority.clone()),
      "signature-agent" => Some(signature_agent.trim().to_owned()),
      _ => None,
    },
    keys,
    now_unix,
  )
}

/// Independently verifies any RFC 9421 Ed25519 HTTP message signature against
/// a key set, enforcing required covered components, algorithm, tag, and
/// timestamp bounds.
pub fn verify_message_signature<F>(
  signature_input: &str,
  signature: &str,
  expected_tag: &str,
  required_components: &[&str],
  resolve_component: F,
  keys: &[PublicJwk],
  now_unix: i64,
) -> Result<VerifiedSignature, BotAuthError>
where
  F: Fn(&str) -> Option<String>,
{
  let parsed_input = parse_signature_input(signature_input)?;
  let sig_bytes = parse_signature_header(signature, &parsed_input.label)?;

  for req in required_components {
    if !parsed_input.components.iter().any(|c| c == req) {
      return Err(BotAuthError::MissingCoveredComponent((*req).to_owned()));
    }
  }

  let alg = parsed_input
    .params
    .get("alg")
    .and_then(ParamValue::as_str)
    .ok_or_else(|| BotAuthError::InvalidParameter("missing alg".to_owned()))?;
  if alg != SIGNATURE_ALG_ED25519 {
    return Err(BotAuthError::InvalidParameter(format!("unsupported alg \"{alg}\"")));
  }

  let tag = parsed_input
    .params
    .get("tag")
    .and_then(ParamValue::as_str)
    .ok_or_else(|| BotAuthError::InvalidParameter("missing tag".to_owned()))?;
  if tag != expected_tag {
    return Err(BotAuthError::InvalidParameter(format!(
      "expected tag \"{expected_tag}\", got \"{tag}\""
    )));
  }

  let key_id = parsed_input
    .params
    .get("keyid")
    .and_then(ParamValue::as_str)
    .filter(|k| !k.is_empty())
    .ok_or_else(|| BotAuthError::InvalidParameter("missing keyid".to_owned()))?;

  let nonce = parsed_input
    .params
    .get("nonce")
    .and_then(ParamValue::as_str)
    .filter(|n| !n.is_empty())
    .ok_or_else(|| BotAuthError::InvalidParameter("missing nonce".to_owned()))?;

  let created = parsed_input
    .params
    .get("created")
    .and_then(ParamValue::as_int)
    .ok_or_else(|| BotAuthError::InvalidParameter("missing created".to_owned()))?;
  let expires = parsed_input
    .params
    .get("expires")
    .and_then(ParamValue::as_int)
    .ok_or_else(|| BotAuthError::InvalidParameter("missing expires".to_owned()))?;

  validate_timestamps(created, expires, now_unix)?;

  let jwk = keys
    .iter()
    .find(|key| key.kid == key_id)
    .ok_or_else(|| BotAuthError::UnknownKey(key_id.to_owned()))?;
  let verifying_key = jwk.verifying_key()?;

  let mut resolved = Vec::with_capacity(parsed_input.components.len());
  for name in &parsed_input.components {
    let value = resolve_component(name).ok_or_else(|| BotAuthError::MissingCoveredComponent(name.clone()))?;
    resolved.push((name.clone(), value));
  }
  let borrowed: Vec<(&str, &str)> = resolved.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
  let base = build_signature_base(&borrowed, &parsed_input.raw_params)?;

  let ed_sig = Signature::from_bytes(&sig_bytes);
  verifying_key
    .verify_strict(base.as_bytes(), &ed_sig)
    .map_err(|_| BotAuthError::VerificationFailed)?;

  Ok(VerifiedSignature {
    label: parsed_input.label,
    key_id: key_id.to_owned(),
    created,
    expires,
    nonce: nonce.to_owned(),
    tag: tag.to_owned(),
    covered_components: parsed_input.components,
  })
}

fn validate_timestamps(created: i64, expires: i64, now_unix: i64) -> Result<(), BotAuthError> {
  if expires <= created {
    return Err(BotAuthError::InvalidTimestamp("expires must exceed created".to_owned()));
  }
  let max_window = i64::try_from(MAX_VALIDITY_SECS).unwrap_or(900);
  if expires.saturating_sub(created) > max_window {
    return Err(BotAuthError::InvalidTimestamp(format!(
      "validity window exceeds {MAX_VALIDITY_SECS}s"
    )));
  }
  if created > now_unix.saturating_add(MAX_CLOCK_SKEW_SECS) {
    return Err(BotAuthError::InvalidTimestamp(
      "signature created timestamp is in the future".to_owned(),
    ));
  }
  if now_unix > expires.saturating_add(MAX_CLOCK_SKEW_SECS) {
    return Err(BotAuthError::InvalidTimestamp("signature has expired".to_owned()));
  }
  Ok(())
}

fn build_signature_base(components: &[(&str, &str)], raw_params: &str) -> Result<String, BotAuthError> {
  let mut lines = Vec::with_capacity(components.len() + 1);
  for (name, value) in components {
    let encoded_name = format_sfv_string(name)?;
    lines.push(format!("{encoded_name}: {value}"));
  }
  lines.push(format!(r#""@signature-params": {raw_params}"#));
  Ok(lines.join("\n"))
}

fn origin_matches(pattern: &str, url: &Url) -> bool {
  let trimmed = pattern.trim();
  if trimmed.is_empty() || !matches!(url.scheme(), "http" | "https") {
    return false;
  }
  let Some(url_host) = url.host_str().map(str::to_ascii_lowercase) else {
    return false;
  };
  let url_port = url.port_or_known_default();

  if trimmed.contains("://") {
    let Ok(allowed) = Url::parse(trimmed) else {
      return false;
    };
    if !allowed.username().is_empty() || allowed.password().is_some() {
      return false;
    }
    let Some(allowed_host) = allowed.host_str().map(str::to_ascii_lowercase) else {
      return false;
    };
    return allowed.scheme() == url.scheme() && allowed_host == url_host && allowed.port_or_known_default() == url_port;
  }

  let lower = trimmed.to_ascii_lowercase();
  if let Some(suffix) = lower.strip_prefix("*.") {
    if suffix.is_empty() || suffix.contains('*') || suffix.contains('/') {
      return false;
    }
    // Wildcard `*.example.com` matches subdomains only (never bare `example.com`).
    let dotted = format!(".{suffix}");
    return url_host.ends_with(&dotted) && url_host.len() > dotted.len();
  }

  if lower.contains('/') || lower.contains('*') {
    return false;
  }

  // Exact host or host:port pattern.
  if let Some((host_part, port_part)) = split_host_port(&lower) {
    let Ok(port) = port_part.parse::<u16>() else {
      return false;
    };
    return host_part == url_host && url_port == Some(port);
  }
  lower == url_host
}

fn split_host_port(value: &str) -> Option<(&str, &str)> {
  if let Some(rest) = value.strip_prefix('[') {
    let end = rest.find(']')?;
    let host = &value[..=end + 1];
    let after = &rest[end + 1..];
    let port = after.strip_prefix(':')?;
    return Some((host, port));
  }
  let (host, port) = value.rsplit_once(':')?;
  if host.contains(':') {
    return None;
  }
  Some((host, port))
}

fn is_valid_sfv_key(key: &str) -> bool {
  let mut chars = key.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  if !(first.is_ascii_lowercase() || first == '*') {
    return false;
  }
  chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | '*'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParamValue {
  Str(String),
  Int(i64),
}

impl ParamValue {
  fn as_str(&self) -> Option<&str> {
    match self {
      Self::Str(s) => Some(s.as_str()),
      Self::Int(_) => None,
    }
  }

  const fn as_int(&self) -> Option<i64> {
    match self {
      Self::Int(n) => Some(*n),
      Self::Str(_) => None,
    }
  }
}

struct ParsedSignatureInput {
  label: String,
  components: Vec<String>,
  params: BTreeMap<String, ParamValue>,
  raw_params: String,
}

fn parse_signature_input(header: &str) -> Result<ParsedSignatureInput, BotAuthError> {
  let trimmed = header.trim();
  let (label, raw_params) = trimmed
    .split_once('=')
    .ok_or_else(|| BotAuthError::InvalidStructuredField("Signature-Input missing '='".to_owned()))?;
  let label = label.trim();
  if !is_valid_sfv_key(label) {
    return Err(BotAuthError::InvalidStructuredField(format!(
      "invalid Signature-Input label \"{label}\""
    )));
  }
  let raw_params = raw_params.trim();
  let mut cursor = raw_params
    .strip_prefix('(')
    .ok_or_else(|| BotAuthError::InvalidStructuredField("Signature-Input inner list must start with '('".to_owned()))?;

  let mut components = Vec::new();
  loop {
    cursor = cursor.trim_start_matches(' ');
    if let Some(after_close) = cursor.strip_prefix(')') {
      cursor = after_close;
      break;
    }
    let (item, rest) = parse_quoted_string(cursor)?;
    components.push(item);
    cursor = rest;
    if !cursor.is_empty() && !cursor.starts_with(' ') && !cursor.starts_with(')') {
      return Err(BotAuthError::InvalidStructuredField(
        "unexpected separator inside covered component list".to_owned(),
      ));
    }
  }

  let mut params = BTreeMap::new();
  while !cursor.is_empty() {
    let rest = cursor
      .strip_prefix(';')
      .ok_or_else(|| BotAuthError::InvalidStructuredField("expected ';' before signature parameter".to_owned()))?;
    let eq_pos = rest
      .find('=')
      .ok_or_else(|| BotAuthError::InvalidStructuredField("signature parameter missing '='".to_owned()))?;
    let key = &rest[..eq_pos];
    if !is_valid_sfv_key(key) {
      return Err(BotAuthError::InvalidStructuredField(format!(
        "invalid parameter name \"{key}\""
      )));
    }
    let val_start = &rest[eq_pos + 1..];
    let (val, next) = if val_start.starts_with('"') {
      let (s, next) = parse_quoted_string(val_start)?;
      (ParamValue::Str(s), next)
    } else {
      let end = val_start.find(';').unwrap_or(val_start.len());
      let raw_num = &val_start[..end];
      let n = raw_num
        .parse::<i64>()
        .map_err(|e| BotAuthError::InvalidStructuredField(format!("invalid integer param \"{key}\": {e}")))?;
      (ParamValue::Int(n), &val_start[end..])
    };
    if params.insert(key.to_owned(), val).is_some() {
      return Err(BotAuthError::InvalidStructuredField(format!(
        "duplicate parameter \"{key}\""
      )));
    }
    cursor = next;
  }

  Ok(ParsedSignatureInput {
    label: label.to_owned(),
    components,
    params,
    raw_params: raw_params.to_owned(),
  })
}

fn parse_quoted_string(input: &str) -> Result<(String, &str), BotAuthError> {
  let Some(rest) = input.strip_prefix('"') else {
    return Err(BotAuthError::InvalidStructuredField(
      "expected opening '\"' for RFC 8941 String".to_owned(),
    ));
  };
  let mut out = String::new();
  let mut chars = rest.char_indices();
  while let Some((idx, ch)) = chars.next() {
    match ch {
      '"' => return Ok((out, &rest[idx + 1..])),
      '\\' => {
        let (_, escaped) = chars
          .next()
          .ok_or_else(|| BotAuthError::InvalidStructuredField("unterminated escape sequence".to_owned()))?;
        if escaped != '\\' && escaped != '"' {
          return Err(BotAuthError::InvalidStructuredField(format!(
            "invalid escape '\\{escaped}'"
          )));
        }
        out.push(escaped);
      },
      '\x20'..='\x7E' => out.push(ch),
      _ => {
        return Err(BotAuthError::InvalidStructuredField(
          "non-printable character in RFC 8941 String".to_owned(),
        ));
      },
    }
  }
  Err(BotAuthError::InvalidStructuredField(
    "unterminated RFC 8941 String".to_owned(),
  ))
}

fn parse_signature_header(header: &str, expected_label: &str) -> Result<[u8; 64], BotAuthError> {
  let trimmed = header.trim();
  let (label, rest) = trimmed
    .split_once('=')
    .ok_or_else(|| BotAuthError::InvalidStructuredField("Signature header missing '='".to_owned()))?;
  if label.trim() != expected_label {
    return Err(BotAuthError::InvalidStructuredField(format!(
      "Signature label \"{}\" does not match Signature-Input label \"{expected_label}\"",
      label.trim()
    )));
  }
  let inner = rest
    .trim()
    .strip_prefix(':')
    .and_then(|s| s.strip_suffix(':'))
    .ok_or_else(|| BotAuthError::InvalidStructuredField("Signature must be a :base64: byte sequence".to_owned()))?;
  let decoded = STANDARD
    .decode(inner)
    .map_err(|e| BotAuthError::InvalidStructuredField(format!("invalid Signature base64: {e}")))?;
  decoded
    .try_into()
    .map_err(|_| BotAuthError::InvalidStructuredField("Ed25519 signature must be exactly 64 bytes".to_owned()))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn jwk_thumbprint_matches_rfc_7638_and_validates_key() {
    let seed = [42_u8; 32];
    let (cfg, jwk) = BotAuthSignerConfig::from_seed(
      seed,
      "https://monitor.example.com/.well-known/http-message-signatures-directory",
      vec!["https://app.example.com".to_owned()],
    );
    assert_eq!(jwk.kty, "OKP");
    assert_eq!(jwk.crv, "Ed25519");
    assert_eq!(jwk.key_use, "sig");
    assert_eq!(jwk.alg, "EdDSA");
    assert_eq!(jwk.kid, jwk.thumbprint());
    assert_eq!(cfg.key_id, jwk.kid);
    assert!(jwk.verifying_key().is_ok());

    let mut bad_kid = jwk;
    bad_kid.kid = "wrong-thumbprint".to_owned();
    assert!(matches!(
      bad_kid.verifying_key(),
      Err(BotAuthError::InvalidPublicJwk(_))
    ));
  }

  #[test]
  fn signer_config_debug_redacts_private_seed() {
    let (cfg, _) = BotAuthSignerConfig::generate(
      "https://monitor.example.com/.well-known/http-message-signatures-directory",
      vec!["https://app.example.com".to_owned()],
    );
    let rendered = format!("{cfg:?}");
    assert!(rendered.contains("[REDACTED]"));
    assert!(!rendered.contains(&cfg.private_key_seed_b64));
  }

  #[test]
  fn sign_and_independently_verify_request_signature() {
    let (cfg, jwk) = BotAuthSignerConfig::generate(
      "https://monitor.example.com/.well-known/http-message-signatures-directory",
      vec!["https://app.example.com".to_owned(), "*.staging.example.com".to_owned()],
    );
    let url = Url::parse("https://app.example.com/checkout?item=1").unwrap();
    let now = 1_750_000_000_i64;
    let signed = sign_request_at(&cfg, &url, now, "fixed-nonce-123").unwrap();

    assert_eq!(
      signed.signature_agent,
      r#""https://monitor.example.com/.well-known/http-message-signatures-directory""#
    );
    assert!(
      signed
        .signature_input
        .starts_with(r#"sig1=("@authority" "signature-agent");"#)
    );
    assert!(signed.signature_input.contains(r#"alg="ed25519""#));
    assert!(signed.signature_input.contains(r#"tag="web-bot-auth""#));
    assert!(signed.signature.starts_with("sig1=:"));

    let verified = verify_request_signature(
      &url,
      &signed.signature_agent,
      &signed.signature_input,
      &signed.signature,
      std::slice::from_ref(&jwk),
      now + 30,
    )
    .unwrap();
    assert_eq!(verified.key_id, jwk.kid);
    assert_eq!(verified.tag, WEB_BOT_AUTH_TAG);
    assert_eq!(verified.nonce, "fixed-nonce-123");

    // Tampering with @authority must fail verification.
    let other_url = Url::parse("https://evil.example.com/checkout").unwrap();
    assert!(matches!(
      verify_request_signature(
        &other_url,
        &signed.signature_agent,
        &signed.signature_input,
        &signed.signature,
        std::slice::from_ref(&jwk),
        now + 30,
      ),
      Err(BotAuthError::VerificationFailed)
    ));

    // Expired signature must fail verification.
    assert!(matches!(
      verify_request_signature(
        &url,
        &signed.signature_agent,
        &signed.signature_input,
        &signed.signature,
        &[jwk],
        now + 1000,
      ),
      Err(BotAuthError::InvalidTimestamp(_))
    ));
  }

  #[test]
  fn refuses_origins_outside_allowlist_and_empty_allowlist() {
    let (cfg, _) = BotAuthSignerConfig::generate(
      "https://monitor.example.com/.well-known/http-message-signatures-directory",
      vec![
        "https://app.example.com".to_owned(),
        "*.internal.example.com".to_owned(),
      ],
    );

    let allowed_exact = Url::parse("https://app.example.com/health").unwrap();
    let allowed_sub = Url::parse("https://api.internal.example.com/v1").unwrap();
    let wrong_scheme = Url::parse("http://app.example.com/health").unwrap();
    let wrong_port = Url::parse("https://app.example.com:8443/health").unwrap();
    let bare_wildcard = Url::parse("https://internal.example.com/v1").unwrap();
    let third_party = Url::parse("https://third-party.test/pixel").unwrap();

    assert!(cfg.allows_url(&allowed_exact));
    assert!(cfg.allows_url(&allowed_sub));
    assert!(!cfg.allows_url(&wrong_scheme));
    assert!(!cfg.allows_url(&wrong_port));
    assert!(!cfg.allows_url(&bare_wildcard));
    assert!(!cfg.allows_url(&third_party));

    assert!(matches!(
      sign_request(&cfg, &third_party),
      Err(BotAuthError::OriginNotAllowed(_))
    ));
    assert_eq!(sign_request_if_allowed(&cfg, &third_party).unwrap(), None);

    let (empty_cfg, _) = BotAuthSignerConfig::generate(
      "https://monitor.example.com/.well-known/http-message-signatures-directory",
      Vec::new(),
    );
    assert!(!empty_cfg.allows_url(&allowed_exact));
    assert!(matches!(
      sign_request(&empty_cfg, &allowed_exact),
      Err(BotAuthError::OriginNotAllowed(_))
    ));
  }

  #[test]
  fn extract_authority_omits_default_ports_and_keeps_custom_ports() {
    assert_eq!(
      extract_authority(&Url::parse("https://App.Example.COM:443/path").unwrap()).unwrap(),
      "app.example.com"
    );
    assert_eq!(
      extract_authority(&Url::parse("https://App.Example.COM:8443/path").unwrap()).unwrap(),
      "app.example.com:8443"
    );
    assert_eq!(
      extract_authority(&Url::parse("http://localhost:80/path").unwrap()).unwrap(),
      "localhost"
    );
    assert_eq!(
      extract_authority(&Url::parse("http://localhost:8080/path").unwrap()).unwrap(),
      "localhost:8080"
    );
  }
}
