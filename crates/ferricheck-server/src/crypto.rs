//! Encryption at rest. Operator keys (`FERRICHECK_SECRET_KEY`, and the
//! previous ones while a rotation runs) seal two things: each
//! organization's own data key, wrapped, and the few values that belong to
//! no organization (a person's TOTP secret, short-lived tokens). An
//! organization's values are sealed with its data key, so rotating the
//! operator key rewraps a handful of data keys rather than re-encrypting
//! every secret, and an organization's key can be rotated on its own.
//!
//! Formats, each AES-256-GCM with a 96-bit random nonce:
//! - under a data key: `0x01 || key id (16) || nonce || ciphertext`,
//!   authenticated with the organization's id and the value's purpose;
//! - under an operator key: `0x02 || key id (8) || nonce || ciphertext`,
//!   authenticated with the purpose;
//! - a wrapped data key: `key id (8) || nonce || ciphertext`,
//!   authenticated with the organization's id.
//!
//! The purpose binds a value to where it is kept: a sealed webhook secret
//! copied into a variable's column, or into another organization's row,
//! does not open.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use anyhow::{Context, anyhow};
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Argon2, PasswordHash};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rand::RngExt;
use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::RwLock;
use uuid::Uuid;

const NONCE_LEN: usize = 12;
const UNDER_DATA_KEY: u8 = 1;
const UNDER_OPERATOR_KEY: u8 = 2;
/// How long a replica keeps using an organization's data key before asking
/// again which is current, so a rotation reaches every replica.
const ACTIVE_FOR: Duration = Duration::from_secs(60);

/// Where a sealed value is kept, bound into its authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
  Variable,
  BrowserFile,
  Channel,
  OtlpHeaders,
  SsoClientSecret,
  TrialEnv,
  SecretStore,
  Totp,
  Confirmation,
  OauthState,
  Relay,
  IssuerKey,
  PushKey,
  PushSubscription,
  StatusWebhookUrl,
  StatusWebhookSecret,
  StatusSubscriberToken,
  RecordedSecret,
  Mail,
  BrowserProfile,
  SamlSpKey,
  AnthropicKey,
  AiProvider,
  AuditDestination,
  PasskeySignIn,
}

impl Purpose {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Variable => "variable",
      Self::BrowserFile => "browser_file",
      Self::Channel => "channel",
      Self::OtlpHeaders => "otlp_headers",
      Self::SsoClientSecret => "sso_client_secret",
      Self::TrialEnv => "trial_env",
      Self::SecretStore => "secret_store",
      Self::Totp => "totp",
      Self::Confirmation => "confirmation",
      Self::OauthState => "oauth_state",
      Self::Relay => "relay",
      Self::IssuerKey => "issuer_key",
      Self::PushKey => "push_key",
      Self::PushSubscription => "push_subscription",
      Self::StatusWebhookUrl => "status_webhook_url",
      Self::StatusWebhookSecret => "status_webhook_secret",
      Self::StatusSubscriberToken => "status_subscriber_token",
      Self::RecordedSecret => "recorded_secret",
      Self::Mail => "mail",
      Self::BrowserProfile => "browser_profile",
      Self::SamlSpKey => "saml_sp_key",
      Self::AnthropicKey => "anthropic_key",
      Self::AiProvider => "ai_provider",
      Self::AuditDestination => "audit_destination",
      Self::PasskeySignIn => "passkey_sign_in",
    }
  }
}

fn nonce() -> [u8; NONCE_LEN] {
  rand::rng().random()
}

fn encrypt(cipher: &Aes256Gcm, plaintext: &[u8], aad: &[u8]) -> anyhow::Result<([u8; NONCE_LEN], Vec<u8>)> {
  let nonce = nonce();
  let ciphertext = cipher
    .encrypt(&Nonce::from(nonce), Payload { msg: plaintext, aad })
    .map_err(|_| anyhow!("encryption failed"))?;
  Ok((nonce, ciphertext))
}

fn decrypt(cipher: &Aes256Gcm, nonce: &[u8], ciphertext: &[u8], aad: &[u8]) -> anyhow::Result<Vec<u8>> {
  let nonce: [u8; NONCE_LEN] = nonce.try_into()?;
  cipher
    .decrypt(&Nonce::from(nonce), Payload { msg: ciphertext, aad })
    .map_err(|_| anyhow!("decryption failed: wrong key or corrupt value"))
}

/// One operator key and its id: the first 8 bytes of its SHA-256.
struct OperatorKey {
  id: [u8; 8],
  cipher: Aes256Gcm,
  /// A key derived from it for each purpose in [`SEALED_FOR_ANYONE`],
  /// in that order.
  anonymous: Vec<Aes256Gcm>,
}

/// What anyone, signed in or not, can have sealed on demand, each under a
/// key of its own derived from the operator key: a random nonce is safe
/// for a bounded number of values per key, and the operator key's are
/// kept for secrets at rest. All of them are short-lived state carried by
/// the client, so changing their keys drops only sign-ins in progress.
const SEALED_FOR_ANYONE: [Purpose; 2] = [Purpose::PasskeySignIn, Purpose::OauthState];

impl OperatorKey {
  fn cipher_for(&self, purpose: Purpose) -> &Aes256Gcm {
    SEALED_FOR_ANYONE
      .iter()
      .position(|anyone| *anyone == purpose)
      .map_or(&self.cipher, |at| &self.anonymous[at])
  }

  fn from_base64(key: &str) -> anyhow::Result<Self> {
    let bytes = STANDARD
      .decode(key.trim())
      .context("FERRICHECK_SECRET_KEY is not base64")?;
    let cipher =
      Aes256Gcm::new_from_slice(&bytes).map_err(|_| anyhow!("FERRICHECK_SECRET_KEY must decode to 32 bytes"))?;
    let digest = Sha256::digest(&bytes);
    let mut id = [0_u8; 8];
    id.copy_from_slice(&digest[..8]);
    let derive = hkdf::Hkdf::<Sha256>::new(None, &bytes);
    let anonymous = SEALED_FOR_ANYONE
      .iter()
      .map(|purpose| {
        let mut derived = [0_u8; 32];
        derive
          .expand(
            format!("ferricheck sealed for anyone: {}", purpose.as_str()).as_bytes(),
            &mut derived,
          )
          .map_err(|_| anyhow!("deriving the {} key", purpose.as_str()))?;
        Aes256Gcm::new_from_slice(&derived).map_err(|_| anyhow!("deriving the {} key", purpose.as_str()))
      })
      .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Self { id, cipher, anonymous })
  }
}

/// The operator keys: the one that seals, and those that still open.
#[derive(Clone)]
pub struct Crypto {
  active: Arc<OperatorKey>,
  previous: Arc<Vec<OperatorKey>>,
}

impl std::fmt::Debug for Crypto {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Crypto(..)")
  }
}

impl Crypto {
  /// `active` seals; `previous` (comma separated) only open, while a
  /// rotation moves what they sealed to the active key.
  pub fn new(active: &str, previous: &str) -> anyhow::Result<Self> {
    let active = OperatorKey::from_base64(active)?;
    let previous = previous
      .split(',')
      .map(str::trim)
      .filter(|key| !key.is_empty())
      .map(OperatorKey::from_base64)
      .collect::<anyhow::Result<Vec<_>>>()
      .context("FERRICHECK_SECRET_KEYS_PREVIOUS")?;
    Ok(Self {
      active: Arc::new(active),
      previous: Arc::new(previous),
    })
  }

  pub fn from_base64(key: &str) -> anyhow::Result<Self> {
    Self::new(key, "")
  }

  /// The active key's id, as `ferricheck-server keys status` prints it.
  #[must_use]
  pub fn active_id(&self) -> [u8; 8] {
    self.active.id
  }

  /// Every configured key's id, the active one first.
  #[must_use]
  pub fn ids(&self) -> Vec<[u8; 8]> {
    std::iter::once(self.active.id)
      .chain(self.previous.iter().map(|key| key.id))
      .collect()
  }

  fn key(&self, id: &[u8]) -> anyhow::Result<&OperatorKey> {
    std::iter::once(self.active.as_ref())
      .chain(self.previous.iter())
      .find(|key| key.id == id)
      .ok_or_else(|| anyhow!("sealed under operator key {} that is not configured", hex::encode(id)))
  }

  /// Seals what belongs to no organization.
  pub fn seal(&self, purpose: Purpose, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
    let (nonce, ciphertext) = encrypt(self.active.cipher_for(purpose), plaintext, purpose.as_str().as_bytes())?;
    let mut sealed = Vec::with_capacity(1 + 8 + NONCE_LEN + ciphertext.len());
    sealed.push(UNDER_OPERATOR_KEY);
    sealed.extend_from_slice(&self.active.id);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
  }

  pub fn open(&self, purpose: Purpose, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let rest = sealed
      .strip_prefix(&[UNDER_OPERATOR_KEY])
      .ok_or_else(|| anyhow!("not sealed under an operator key"))?;
    let (id, rest) = rest
      .split_at_checked(8)
      .ok_or_else(|| anyhow!("sealed value too short"))?;
    let (nonce, ciphertext) = rest
      .split_at_checked(NONCE_LEN)
      .ok_or_else(|| anyhow!("sealed value too short"))?;
    decrypt(
      self.key(id)?.cipher_for(purpose),
      nonce,
      ciphertext,
      purpose.as_str().as_bytes(),
    )
  }

  pub fn seal_json<T: serde::Serialize>(&self, purpose: Purpose, value: &T) -> anyhow::Result<Vec<u8>> {
    self.seal(purpose, &serde_json::to_vec(value)?)
  }

  pub fn open_json<T: serde::de::DeserializeOwned>(&self, purpose: Purpose, sealed: &[u8]) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(&self.open(purpose, sealed)?)?)
  }

  /// Whether `sealed` was sealed under an operator key that is not the
  /// active one, so a rotation re-seals it.
  #[must_use]
  pub fn stale(&self, sealed: &[u8]) -> bool {
    sealed.first() == Some(&UNDER_OPERATOR_KEY) && sealed.get(1..9) != Some(&self.active.id[..])
  }

  /// A data key, wrapped by the active operator key for `org`.
  fn wrap(&self, org: Uuid, key: &[u8; 32]) -> anyhow::Result<Vec<u8>> {
    let (nonce, ciphertext) = encrypt(&self.active.cipher, key, org.as_bytes())?;
    let mut wrapped = Vec::with_capacity(8 + NONCE_LEN + ciphertext.len());
    wrapped.extend_from_slice(&self.active.id);
    wrapped.extend_from_slice(&nonce);
    wrapped.extend_from_slice(&ciphertext);
    Ok(wrapped)
  }

  fn unwrap_key(&self, org: Uuid, wrapped: &[u8]) -> anyhow::Result<Aes256Gcm> {
    let (id, rest) = wrapped
      .split_at_checked(8)
      .ok_or_else(|| anyhow!("wrapped key too short"))?;
    let (nonce, ciphertext) = rest
      .split_at_checked(NONCE_LEN)
      .ok_or_else(|| anyhow!("wrapped key too short"))?;
    let key = decrypt(&self.key(id)?.cipher, nonce, ciphertext, org.as_bytes())?;
    Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("a data key is 32 bytes"))
  }

  /// A new random data key for `org`, wrapped under the active key.
  pub fn new_data_key(&self, org: Uuid) -> anyhow::Result<Vec<u8>> {
    let key: [u8; 32] = rand::rng().random();
    self.wrap(org, &key)
  }

  /// A data key wrapped under another operator key, wrapped under the
  /// active one instead.
  pub fn rewrap(&self, org: Uuid, wrapped: &[u8]) -> anyhow::Result<Vec<u8>> {
    let (id, rest) = wrapped
      .split_at_checked(8)
      .ok_or_else(|| anyhow!("wrapped key too short"))?;
    let (nonce, ciphertext) = rest
      .split_at_checked(NONCE_LEN)
      .ok_or_else(|| anyhow!("wrapped key too short"))?;
    let key: [u8; 32] = decrypt(&self.key(id)?.cipher, nonce, ciphertext, org.as_bytes())?
      .try_into()
      .map_err(|_| anyhow!("a data key is 32 bytes"))?;
    self.wrap(org, &key)
  }

  /// A value sealed before data keys existed: `nonce || ciphertext` under
  /// the operator key, without associated data. Only the data migration
  /// that re-seals them reads this.
  pub(crate) fn open_unversioned(&self, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let (nonce, ciphertext) = sealed
      .split_at_checked(NONCE_LEN)
      .ok_or_else(|| anyhow!("sealed value is shorter than its nonce"))?;
    std::iter::once(self.active.as_ref())
      .chain(self.previous.iter())
      .find_map(|key| decrypt(&key.cipher, nonce, ciphertext, b"").ok())
      .ok_or_else(|| anyhow!("decryption failed: wrong key or corrupt value"))
  }
}

/// The operator key id a wrapped data key names.
#[must_use]
pub fn wrapped_under(wrapped: &[u8]) -> Option<[u8; 8]> {
  wrapped.get(..8).and_then(|id| id.try_into().ok())
}

/// The data key a value sealed under one names.
#[must_use]
pub fn data_key_of(sealed: &[u8]) -> Option<Uuid> {
  (sealed.first() == Some(&UNDER_DATA_KEY))
    .then(|| sealed.get(1..17).and_then(|id| Uuid::from_slice(id).ok()))
    .flatten()
}

struct DataKey {
  id: Uuid,
  cipher: Aes256Gcm,
}

fn aad(org: Uuid, purpose: Purpose) -> Vec<u8> {
  let mut aad = org.as_bytes().to_vec();
  aad.extend_from_slice(purpose.as_str().as_bytes());
  aad
}

impl DataKey {
  fn seal(&self, org: Uuid, purpose: Purpose, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
    let (nonce, ciphertext) = encrypt(&self.cipher, plaintext, &aad(org, purpose))?;
    let mut sealed = Vec::with_capacity(1 + 16 + NONCE_LEN + ciphertext.len());
    sealed.push(UNDER_DATA_KEY);
    sealed.extend_from_slice(self.id.as_bytes());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
  }

  fn open(&self, org: Uuid, purpose: Purpose, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let rest = sealed.get(17..).ok_or_else(|| anyhow!("sealed value too short"))?;
    let (nonce, ciphertext) = rest
      .split_at_checked(NONCE_LEN)
      .ok_or_else(|| anyhow!("sealed value too short"))?;
    decrypt(&self.cipher, nonce, ciphertext, &aad(org, purpose))
  }
}

/// Organizations' data keys: created on first use, unwrapped once per
/// replica and kept, the current one asked again every minute.
#[derive(Clone)]
pub struct OrgKeys {
  db: PgPool,
  crypto: Crypto,
  keys: Arc<RwLock<FxHashMap<Uuid, Arc<DataKey>>>>,
  current: Arc<RwLock<FxHashMap<Uuid, (Uuid, Instant)>>>,
}

impl OrgKeys {
  #[must_use]
  pub fn new(db: PgPool, crypto: Crypto) -> Self {
    Self {
      db,
      crypto,
      keys: Arc::default(),
      current: Arc::default(),
    }
  }

  async fn key(&self, org: Uuid, id: Uuid) -> anyhow::Result<Arc<DataKey>> {
    if let Some(key) = self.keys.read().await.get(&id) {
      return Ok(key.clone());
    }
    let wrapped = sqlx::query_scalar!("SELECT wrapped FROM org_keys WHERE id = $1 AND org_id = $2", id, org)
      .fetch_optional(&self.db)
      .await?
      .ok_or_else(|| anyhow!("data key {id} of the organization is gone"))?;
    let key = Arc::new(DataKey {
      id,
      cipher: self.crypto.unwrap_key(org, &wrapped)?,
    });
    self.keys.write().await.insert(id, key.clone());
    Ok(key)
  }

  /// The organization's current data key, created if it has none.
  async fn current(&self, org: Uuid) -> anyhow::Result<Arc<DataKey>> {
    if let Some((id, at)) = self.current.read().await.get(&org).copied()
      && at.elapsed() < ACTIVE_FOR
    {
      return self.key(org, id).await;
    }
    let mut id = sqlx::query_scalar!("SELECT id FROM org_keys WHERE org_id = $1 AND retired_at IS NULL", org)
      .fetch_optional(&self.db)
      .await?;
    if id.is_none() {
      sqlx::query!(
        "INSERT INTO org_keys (org_id, wrapped) VALUES ($1, $2) ON CONFLICT (org_id) WHERE retired_at IS NULL DO NOTHING",
        org,
        self.crypto.new_data_key(org)?,
      )
      .execute(&self.db)
      .await?;
      id = sqlx::query_scalar!("SELECT id FROM org_keys WHERE org_id = $1 AND retired_at IS NULL", org)
        .fetch_optional(&self.db)
        .await?;
    }
    let id = id.ok_or_else(|| anyhow!("the organization has no data key"))?;
    self.current.write().await.insert(org, (id, Instant::now()));
    self.key(org, id).await
  }

  /// Seals one of the organization's values with its current data key.
  pub async fn seal(&self, org: Uuid, purpose: Purpose, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
    self.current(org).await?.seal(org, purpose, plaintext)
  }

  pub async fn open(&self, org: Uuid, purpose: Purpose, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let id = data_key_of(sealed).ok_or_else(|| anyhow!("not sealed under a data key"))?;
    self.key(org, id).await?.open(org, purpose, sealed)
  }

  pub async fn seal_json<T: serde::Serialize>(
    &self,
    org: Uuid,
    purpose: Purpose,
    value: &T,
  ) -> anyhow::Result<Vec<u8>> {
    self.seal(org, purpose, &serde_json::to_vec(value)?).await
  }

  pub async fn open_json<T: serde::de::DeserializeOwned>(
    &self,
    org: Uuid,
    purpose: Purpose,
    sealed: &[u8],
  ) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(&self.open(org, purpose, sealed).await?)?)
  }

  /// Opens with the key `sealed` names and seals again with the current
  /// one: what moving a value off a retired data key does.
  pub async fn reseal(&self, org: Uuid, purpose: Purpose, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let plaintext = self.open(org, purpose, sealed).await?;
    self.seal(org, purpose, &plaintext).await
  }

  /// Forgets which key is current, after this replica retired one.
  pub async fn forget(&self, org: Uuid) {
    self.current.write().await.remove(&org);
  }
}

/// A bearer token: `prefix_` plus 32 random bytes. Only its hash is stored.
#[must_use]
pub fn new_token(prefix: &str) -> String {
  let bytes: [u8; 32] = rand::rng().random();
  format!("{prefix}_{}", URL_SAFE_NO_PAD.encode(bytes))
}

#[must_use]
pub fn hash_token(token: &str) -> Vec<u8> {
  Sha256::digest(token.as_bytes()).to_vec()
}

/// Argon2id with the crate's defaults (19 MiB, 2 passes). Slow on purpose,
/// so callers run it on the blocking pool.
pub fn hash_password(password: &str) -> anyhow::Result<String> {
  Argon2::default()
    .hash_password(password.as_bytes())
    .map(|hash| hash.to_string())
    .map_err(|e| anyhow!("hashing failed: {e}"))
}

#[must_use]
pub fn verify_password(password: &str, hash: &str) -> bool {
  PasswordHash::new(hash).is_ok_and(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
}

/// Spends the same time as a real verification, so a login for an unknown
/// email cannot be told apart by how long it takes.
pub fn burn_password_check(password: &str) {
  static DUMMY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
  if let Some(hash) = DUMMY.get_or_init(|| hash_password("ferricheck-dummy").ok()) {
    std::hint::black_box(verify_password(password, hash));
  }
}

/// Whether `a` and `b` are equal, in time that depends on their lengths
/// only.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  a.len() == b.len() && a.iter().zip(b).fold(0_u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
  use super::*;

  fn key(byte: u8) -> String {
    STANDARD.encode([byte; 32])
  }

  #[test]
  fn what_anyone_can_have_sealed_is_under_a_key_of_its_own() {
    let crypto = Crypto::from_base64(&key(7)).unwrap();
    for purpose in SEALED_FOR_ANYONE {
      let sealed = crypto.seal(purpose, b"state").unwrap();
      assert_eq!(crypto.open(purpose, &sealed).unwrap(), b"state");
      let (nonce, ciphertext) = sealed[9..].split_at(NONCE_LEN);
      let aad = purpose.as_str().as_bytes();
      assert!(
        decrypt(&crypto.active.cipher, nonce, ciphertext, aad).is_err(),
        "the operator key itself opens {purpose:?}"
      );
      for other in SEALED_FOR_ANYONE.into_iter().filter(|other| *other != purpose) {
        assert!(
          decrypt(crypto.active.cipher_for(other), nonce, ciphertext, aad).is_err(),
          "{other:?}'s key opens {purpose:?}"
        );
        assert!(crypto.open(other, &sealed).is_err());
      }
      // A secret at rest stays under the operator key itself.
      let stored = crypto.seal(Purpose::Totp, b"secret").unwrap();
      let (nonce, ciphertext) = stored[9..].split_at(NONCE_LEN);
      assert_eq!(
        decrypt(&crypto.active.cipher, nonce, ciphertext, b"totp").unwrap(),
        b"secret"
      );
      assert!(crypto.open(purpose, &stored).is_err());
    }
  }

  #[test]
  fn what_anyone_had_sealed_still_opens_after_a_rotation() {
    let before = Crypto::from_base64(&key(7)).unwrap();
    let after = Crypto::new(&key(8), &key(7)).unwrap();
    for purpose in SEALED_FOR_ANYONE {
      let sealed = before.seal(purpose, b"state").unwrap();
      assert_eq!(after.open(purpose, &sealed).unwrap(), b"state", "{purpose:?}");
      let fresh = after.seal(purpose, b"state").unwrap();
      assert!(before.open(purpose, &fresh).is_err(), "{purpose:?}");
    }
  }

  #[test]
  fn seals_and_opens_under_the_operator_key_for_its_purpose() {
    let crypto = Crypto::from_base64(&key(7)).unwrap();
    let sealed = crypto.seal(Purpose::Totp, b"hunter2").unwrap();
    assert!(!sealed.windows(7).any(|w| w == b"hunter2"));
    assert_eq!(crypto.open(Purpose::Totp, &sealed).unwrap(), b"hunter2");
    assert!(
      crypto.open(Purpose::Relay, &sealed).is_err(),
      "another purpose does not open it"
    );
    let other = Crypto::from_base64(&key(8)).unwrap();
    assert!(other.open(Purpose::Totp, &sealed).is_err());
    assert!(Crypto::from_base64(&STANDARD.encode([1_u8; 16])).is_err());
  }

  #[test]
  fn a_previous_key_still_opens_and_rewraps_to_the_active_one() {
    let old = Crypto::from_base64(&key(7)).unwrap();
    let org = Uuid::now_v7();
    let wrapped = old.wrap(org, &[3_u8; 32]).unwrap();
    let sealed = old.seal(Purpose::Totp, b"hunter2").unwrap();
    let rotated = Crypto::new(&key(8), &key(7)).unwrap();
    assert!(rotated.stale(&sealed));
    assert_eq!(rotated.open(Purpose::Totp, &sealed).unwrap(), b"hunter2");
    let rewrapped = rotated.rewrap(org, &wrapped).unwrap();
    assert_eq!(wrapped_under(&rewrapped), Some(rotated.active_id()));
    assert!(rotated.unwrap_key(org, &rewrapped).is_ok());
    assert!(
      rotated.unwrap_key(Uuid::now_v7(), &rewrapped).is_err(),
      "bound to its organization"
    );
    let without = Crypto::from_base64(&key(8)).unwrap();
    assert!(without.unwrap_key(org, &wrapped).is_err());
  }

  #[test]
  fn a_data_key_seals_for_one_organization_and_purpose() {
    let key = DataKey {
      id: Uuid::now_v7(),
      cipher: Aes256Gcm::new_from_slice(&[5_u8; 32]).unwrap(),
    };
    let (acme, other) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = key.seal(acme, Purpose::Variable, b"t0k3n").unwrap();
    assert_eq!(data_key_of(&sealed), Some(key.id));
    assert_eq!(key.open(acme, Purpose::Variable, &sealed).unwrap(), b"t0k3n");
    assert!(key.open(other, Purpose::Variable, &sealed).is_err());
    assert!(key.open(acme, Purpose::Channel, &sealed).is_err());
  }

  #[test]
  fn passwords_verify() {
    let hash = hash_password("correct horse").unwrap();
    assert!(verify_password("correct horse", &hash));
    assert!(!verify_password("wrong", &hash));
  }

  #[test]
  fn tokens_are_unique_and_prefixed() {
    let a = new_token("fck");
    assert!(a.starts_with("fck_"));
    assert_ne!(a, new_token("fck"));
    assert_eq!(hash_token(&a).len(), 32);
  }
}
