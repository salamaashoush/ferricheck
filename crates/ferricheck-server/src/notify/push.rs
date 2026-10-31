//! Web push to a person's browsers: the message encrypted for the browser
//! as RFC 8291 says (`aes128gcm`), and the request signed with the
//! server's VAPID key (RFC 8292). The key is made once and kept sealed
//! under the operator keys, so every replica signs alike and rotating the
//! operator key re-seals it without changing it: a browser subscribes to
//! the public half, and a new one would leave every subscription deaf. A
//! push service answering 404 or 410 has forgotten the subscription, which
//! is then deleted.

use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::sync::OnceCell;

use crate::crypto::Purpose;
use crate::state::AppState;

/// What a browser gave when it subscribed: where to post and the keys to
/// encrypt for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keys {
  pub p256dh: String,
  pub auth: String,
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
  let mut mac =
    <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
  for part in parts {
    mac.update(part);
  }
  mac.finalize().into_bytes().into()
}

/// HKDF-SHA256 for outputs of at most one block, which is all RFC 8291
/// needs.
fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
  let prk = hmac(salt, &[ikm]);
  hmac(&prk, &[info, &[1]])[..len].to_vec()
}

fn random_key() -> SecretKey {
  loop {
    let bytes: [u8; 32] = rand::rng().random();
    if let Ok(key) = SecretKey::from_slice(&bytes) {
      break key;
    }
  }
}

/// The server's VAPID key, loaded or made once per process.
#[derive(Default)]
pub struct WebPush {
  key: OnceCell<SecretKey>,
}

impl WebPush {
  pub async fn key(&self, state: &AppState) -> anyhow::Result<&SecretKey> {
    self
      .key
      .get_or_try_init(|| async {
        let mut tx = state.db.begin().await?;
        sqlx::query_scalar!(
          r#"SELECT true AS "locked!" FROM pg_advisory_xact_lock(hashtextextended('web_push_keys', 0))"#
        )
        .fetch_one(&mut *tx)
        .await?;
        if let Some(sealed) = sqlx::query_scalar!("SELECT private_key FROM web_push_keys ORDER BY id DESC LIMIT 1")
          .fetch_optional(&mut *tx)
          .await?
        {
          let bytes = state.crypto.open(Purpose::PushKey, &sealed)?;
          return SecretKey::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("the stored web push key is not a P-256 key"));
        }
        let key = random_key();
        sqlx::query!(
          "INSERT INTO web_push_keys (private_key) VALUES ($1)",
          state.crypto.seal(Purpose::PushKey, &key.to_bytes())?,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(key)
      })
      .await
  }
}

/// The public half, as browsers take it in `applicationServerKey`.
#[must_use]
pub fn public_key(key: &SecretKey) -> String {
  URL_SAFE_NO_PAD.encode(key.public_key().to_encoded_point(false).as_bytes())
}

/// The body RFC 8291 describes: a salt, the record size, the server's
/// one-time public key, and the message encrypted in one record.
pub fn encrypt(keys: &Keys, message: &[u8]) -> anyhow::Result<Vec<u8>> {
  let receiver = URL_SAFE_NO_PAD.decode(&keys.p256dh)?;
  let auth = URL_SAFE_NO_PAD.decode(&keys.auth)?;
  let receiver_key =
    PublicKey::from_sec1_bytes(&receiver).map_err(|_| anyhow::anyhow!("the browser's key is not a P-256 key"))?;
  let ephemeral = random_key();
  let sender = ephemeral.public_key().to_encoded_point(false);
  let shared = p256::ecdh::diffie_hellman(ephemeral.to_nonzero_scalar(), receiver_key.as_affine());
  let mut key_info = b"WebPush: info\0".to_vec();
  key_info.extend_from_slice(&receiver);
  key_info.extend_from_slice(sender.as_bytes());
  let ikm = hkdf(&auth, shared.raw_secret_bytes(), &key_info, 32);
  let salt: [u8; 16] = rand::rng().random();
  let cek = hkdf(&salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
  let nonce = hkdf(&salt, &ikm, b"Content-Encoding: nonce\0", 12);
  let mut padded = message.to_vec();
  padded.push(2);
  let cipher = Aes128Gcm::new_from_slice(&cek).map_err(|_| anyhow::anyhow!("bad content key"))?;
  let nonce: [u8; 12] = nonce.as_slice().try_into()?;
  let ciphertext = cipher
    .encrypt(&Nonce::from(nonce), padded.as_slice())
    .map_err(|_| anyhow::anyhow!("encrypting the push failed"))?;
  let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + ciphertext.len());
  body.extend_from_slice(&salt);
  body.extend_from_slice(&4096_u32.to_be_bytes());
  body.push(u8::try_from(sender.as_bytes().len())?);
  body.extend_from_slice(sender.as_bytes());
  body.extend_from_slice(&ciphertext);
  Ok(body)
}

/// The `Authorization` header for a push to `endpoint`: a JWT for the push
/// service's origin, signed with the server's key, beside the public key.
pub fn authorization(key: &SecretKey, endpoint: &str, contact: &str) -> anyhow::Result<String> {
  let origin = url::Url::parse(endpoint)?.origin().ascii_serialization();
  let header = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
  let expires = chrono::Utc::now().timestamp() + 12 * 3600;
  let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&serde_json::json!({
    "aud": origin, "exp": expires, "sub": contact,
  }))?);
  let unsigned = format!("{header}.{claims}");
  let signature: Signature = SigningKey::from(key).sign(unsigned.as_bytes());
  let token = format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()));
  Ok(format!("vapid t={token}, k={}", public_key(key)))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn hkdf_matches_rfc_5869_case_1() {
    let ikm = [0x0b_u8; 22];
    let salt: Vec<u8> = (0x00..=0x0c).collect();
    let info: Vec<u8> = (0xf0..=0xf9).collect();
    let okm = hkdf(&salt, &ikm, &info, 32);
    assert_eq!(
      okm[..16],
      [
        0x3c, 0xb2, 0x5f, 0x25, 0xfa, 0xac, 0xd5, 0x7a, 0x90, 0x43, 0x4f, 0x64, 0xd0, 0x36, 0x2f, 0x2a
      ]
    );
  }

  #[test]
  fn a_push_is_one_record_for_the_browser_and_signed_for_its_service() {
    let server = SecretKey::from_slice(&[7_u8; 32]).unwrap();
    let browser = SecretKey::from_slice(&[9_u8; 32]).unwrap();
    let keys = Keys {
      p256dh: URL_SAFE_NO_PAD.encode(browser.public_key().to_encoded_point(false).as_bytes()),
      auth: URL_SAFE_NO_PAD.encode([3_u8; 16]),
    };
    let body = encrypt(&keys, br#"{"title":"Checkout is down"}"#).unwrap();
    assert_eq!(body[16..20], 4096_u32.to_be_bytes());
    assert_eq!(body[20], 65, "the server's one-time key follows");
    let header = authorization(
      &server,
      "https://push.example.com/send/abc",
      "https://ferricheck.example.com",
    )
    .unwrap();
    assert!(header.starts_with("vapid t="));
    assert!(header.ends_with(&public_key(&server)));
  }
}
