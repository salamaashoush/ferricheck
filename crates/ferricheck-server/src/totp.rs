//! Time-based one-time passwords (RFC 6238): HMAC-SHA1 over 30-second
//! steps, six digits, which is what every authenticator app reads from an
//! `otpauth://` URI.

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use rand::RngExt;
use sha1::Sha1;

pub const STEP_SECONDS: i64 = 30;
const DIGITS: usize = 6;
const MODULUS: u32 = 1_000_000;
/// Steps either side of now a code is still accepted for: a phone whose
/// clock is a little off, or a code typed as it rolled over.
const SKEW: i64 = 1;

/// 160 bits, the HMAC-SHA1 block the RFC recommends.
#[must_use]
pub fn new_secret() -> [u8; 20] {
  rand::rng().random()
}

#[must_use]
pub fn encode(secret: &[u8]) -> String {
  BASE32_NOPAD.encode(secret)
}

/// The code for one time step.
#[must_use]
pub fn code(secret: &[u8], step: i64) -> String {
  let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(secret) else {
    // HMAC takes a key of any length.
    return String::new();
  };
  mac.update(&step.to_be_bytes());
  let digest = mac.finalize().into_bytes();
  let offset = usize::from(digest[digest.len() - 1] & 0x0f);
  let binary = u32::from_be_bytes([
    digest[offset],
    digest[offset + 1],
    digest[offset + 2],
    digest[offset + 3],
  ]) & 0x7fff_ffff;
  format!("{:0width$}", binary % MODULUS, width = DIGITS)
}

#[must_use]
pub fn step_at(unix_seconds: i64) -> i64 {
  unix_seconds.div_euclid(STEP_SECONDS)
}

/// The step `given` is the code for, within the skew around `now`, and
/// later than `used`, the step of the last code accepted. A code cannot be
/// replayed while it is still valid, nor can an older one follow a newer.
#[must_use]
pub fn verify(secret: &[u8], given: &str, now: i64, used: Option<i64>) -> Option<i64> {
  let given: String = given.chars().filter(|c| !c.is_whitespace()).collect();
  if given.len() != DIGITS || !given.chars().all(|c| c.is_ascii_digit()) {
    return None;
  }
  let current = step_at(now);
  (current - SKEW..=current + SKEW)
    .filter(|step| used.is_none_or(|used| *step > used))
    .find(|step| constant_time_eq(code(secret, *step).as_bytes(), given.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  a.len() == b.len() && a.iter().zip(b).fold(0_u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// What an authenticator app scans.
#[must_use]
pub fn uri(secret: &[u8], issuer: &str, account: &str) -> String {
  let label: String = url::form_urlencoded::byte_serialize(format!("{issuer}:{account}").as_bytes()).collect();
  let issuer: String = url::form_urlencoded::byte_serialize(issuer.as_bytes()).collect();
  format!(
    "otpauth://totp/{label}?secret={}&issuer={issuer}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECONDS}",
    encode(secret)
  )
}

/// The URI as a QR code, an SVG data URI an `<img>` can show.
#[must_use]
pub fn qr_data_uri(text: &str) -> Option<String> {
  use base64::Engine;
  let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
  let svg = code
    .render::<qrcode::render::svg::Color<'_>>()
    .min_dimensions(200, 200)
    .quiet_zone(true)
    .build();
  Some(format!(
    "data:image/svg+xml;base64,{}",
    base64::engine::general_purpose::STANDARD.encode(svg)
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  /// RFC 6238 appendix B, SHA-1, truncated to six digits.
  #[test]
  fn matches_the_rfc_vectors() {
    let secret = b"12345678901234567890";
    for (time, expected) in [
      (59, "287082"),
      (1_111_111_109, "081804"),
      (1_111_111_111, "050471"),
      (1_234_567_890, "005924"),
      (2_000_000_000, "279037"),
      (20_000_000_000, "353130"),
    ] {
      assert_eq!(code(secret, step_at(time)), expected, "at {time}");
    }
  }

  #[test]
  fn accepts_a_step_of_drift_and_never_the_same_step_twice() {
    let secret = b"12345678901234567890";
    let now = 1_111_111_111;
    let current = step_at(now);
    let code_now = code(secret, current);
    assert_eq!(verify(secret, &code_now, now, None), Some(current));
    assert_eq!(verify(secret, &code_now, now, Some(current)), None, "replayed");
    assert_eq!(
      verify(secret, &code(secret, current - 1), now, None),
      Some(current - 1),
      "a step late"
    );
    assert_eq!(
      verify(secret, &code(secret, current - 1), now, Some(current)),
      None,
      "older than the last code used"
    );
    assert_eq!(verify(secret, &code(secret, current - 2), now, None), None, "too old");
    assert_eq!(verify(secret, &code(secret, current + 2), now, None), None, "too new");
    assert_eq!(verify(secret, "12345", now, None), None);
    assert_eq!(verify(secret, "abcdef", now, None), None);
    let spaced = format!("{} {}", &code_now[..3], &code_now[3..]);
    assert_eq!(verify(secret, &spaced, now, None), Some(current));
  }

  #[test]
  fn the_uri_names_the_account_and_secret() {
    let uri = uri(b"12345678901234567890", "ferricheck", "salama@example.com");
    assert!(
      uri.starts_with("otpauth://totp/ferricheck%3Asalama%40example.com?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&")
    );
    assert!(qr_data_uri(&uri).is_some_and(|data| data.starts_with("data:image/svg+xml;base64,")));
  }
}
