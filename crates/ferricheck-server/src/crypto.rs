use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use anyhow::{Context, anyhow};
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Argon2, PasswordHash};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rand::RngExt;
use sha2::{Digest, Sha256};

const NONCE_LEN: usize = 12;

#[derive(Clone)]
pub struct Crypto {
  cipher: Aes256Gcm,
  /// Keys the server derives from its secret rather than storing: the web
  /// push signing key, the same on every replica and across restarts.
  derived: [u8; 32],
}

impl std::fmt::Debug for Crypto {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Crypto(..)")
  }
}

impl Crypto {
  pub fn from_base64(key: &str) -> anyhow::Result<Self> {
    let bytes = STANDARD
      .decode(key.trim())
      .context("FERRICHECK_SECRET_KEY is not base64")?;
    let cipher =
      Aes256Gcm::new_from_slice(&bytes).map_err(|_| anyhow!("FERRICHECK_SECRET_KEY must decode to 32 bytes"))?;
    let derived = <hmac::Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&bytes)
      .map_err(|_| anyhow!("FERRICHECK_SECRET_KEY must decode to 32 bytes"))?;
    let derived = hmac::Mac::chain_update(derived, b"ferricheck web push signing key");
    Ok(Self {
      cipher,
      derived: hmac::Mac::finalize(derived).into_bytes().into(),
    })
  }

  /// The web push (VAPID) signing key's 32 secret bytes.
  #[must_use]
  pub fn vapid_secret(&self) -> [u8; 32] {
    self.derived
  }

  /// `nonce || ciphertext`.
  pub fn seal(&self, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
    let nonce: [u8; NONCE_LEN] = rand::rng().random();
    let ciphertext = self
      .cipher
      .encrypt(&Nonce::from(nonce), plaintext)
      .map_err(|_| anyhow!("encryption failed"))?;
    let mut sealed = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
  }

  pub fn open(&self, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let (nonce, ciphertext) = sealed
      .split_at_checked(NONCE_LEN)
      .ok_or_else(|| anyhow!("sealed value is shorter than its nonce"))?;
    let nonce: [u8; NONCE_LEN] = nonce.try_into()?;
    self
      .cipher
      .decrypt(&Nonce::from(nonce), ciphertext)
      .map_err(|_| anyhow!("decryption failed: wrong key or corrupt value"))
  }

  pub fn seal_json<T: serde::Serialize>(&self, value: &T) -> anyhow::Result<Vec<u8>> {
    self.seal(&serde_json::to_vec(value)?)
  }

  pub fn open_json<T: serde::de::DeserializeOwned>(&self, sealed: &[u8]) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(&self.open(sealed)?)?)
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn seals_and_opens() {
    let crypto = Crypto::from_base64(&STANDARD.encode([7_u8; 32])).unwrap();
    let sealed = crypto.seal(b"hunter2").unwrap();
    assert_ne!(&sealed[NONCE_LEN..], b"hunter2");
    assert_eq!(crypto.open(&sealed).unwrap(), b"hunter2");
    let other = Crypto::from_base64(&STANDARD.encode([8_u8; 32])).unwrap();
    assert!(other.open(&sealed).is_err());
    assert!(Crypto::from_base64(&STANDARD.encode([1_u8; 16])).is_err());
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
