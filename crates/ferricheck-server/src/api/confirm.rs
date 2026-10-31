//! Destructive and wide changes made with an API key, or by an agent a
//! person authorized over OAuth, take two requests. The first changes
//! nothing and answers `428 confirmation_required` with the plan (what the
//! change would do) and a token; the same request sent again with the token
//! as `confirmation` goes ahead. An agent or a CI job therefore cannot
//! delete checks without the plan having been in front of whoever drives
//! it. People in the web app confirm in its dialogs, so session requests
//! are never held.
//!
//! The token is sealed with the server's secret key and names the
//! organization, the API key or agent grant, the request and its plan, so
//! it works on any replica, for that credential only, and only while the
//! plan still holds: if the checks changed in between, the answer is a
//! fresh plan and token.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::auth::OrgAccess;
use crate::error::{ApiError, ApiResult, Confirmation};
use crate::state::AppState;

const PREFIX: &str = "fcc_";

/// Long enough for a person to read the plan, short enough that an old
/// token is not lying around.
const LIFETIME: chrono::Duration = chrono::Duration::minutes(10);

#[derive(Serialize, Deserialize)]
struct Claims {
  org: Uuid,
  key: Uuid,
  digest: String,
  expires_at: DateTime<Utc>,
}

/// Lets the change go ahead when the caller is a person or carries a valid
/// token for exactly this request and plan; otherwise refuses it with the
/// plan and a fresh token. `request` is the request body without its
/// `confirmation`, `plan` what it would change and `summary` that in words.
pub fn require(
  state: &AppState,
  access: &OrgAccess,
  action: &str,
  request: &Value,
  plan: Value,
  token: Option<&str>,
  summary: &str,
) -> ApiResult<()> {
  let Some(key_id) = access.actor.credential() else {
    return Ok(());
  };
  let digest = digest(action, request, &plan);
  if token.is_some_and(|token| valid(state, token, access.org_id, key_id, &digest)) {
    return Ok(());
  }
  let expires_at = Utc::now() + LIFETIME;
  let claims = Claims {
    org: access.org_id,
    key: key_id,
    digest,
    expires_at,
  };
  let issued = format!(
    "{PREFIX}{}",
    URL_SAFE_NO_PAD.encode(state.crypto.seal_json(crate::crypto::Purpose::Confirmation, &claims)?)
  );
  let expired_note = if token.is_some() {
    " The confirmation sent has expired or was for a different plan."
  } else {
    ""
  };
  let message = format!(
    "{summary} Nothing was changed.{expired_note} Show this plan to whoever you act for, then send the same request \
     with confirmation set to the token within 10 minutes."
  );
  Err(ApiError::ConfirmationRequired {
    message,
    confirmation: Box::new(Confirmation {
      token: issued,
      expires_at,
      plan,
    }),
  })
}

fn valid(state: &AppState, token: &str, org: Uuid, key: Uuid, digest: &str) -> bool {
  let Some(sealed) = token.strip_prefix(PREFIX).and_then(|t| URL_SAFE_NO_PAD.decode(t).ok()) else {
    return false;
  };
  state
    .crypto
    .open_json::<Claims>(crate::crypto::Purpose::Confirmation, &sealed)
    .is_ok_and(|claims| {
      claims.org == org && claims.key == key && claims.digest == digest && claims.expires_at > Utc::now()
    })
}

fn digest(action: &str, request: &Value, plan: &Value) -> String {
  let mut hash = Sha256::new();
  hash.update(action.as_bytes());
  hash.update([0]);
  hash.update(canonical(request).to_string().as_bytes());
  hash.update([0]);
  hash.update(canonical(plan).to_string().as_bytes());
  hex::encode(hash.finalize())
}

/// Objects with their keys sorted, so the same request reads the same
/// whatever order its fields came in.
#[must_use]
pub fn canonical(value: &Value) -> Value {
  match value {
    Value::Object(map) => {
      let mut keys: Vec<&String> = map.keys().collect();
      keys.sort();
      Value::Object(
        keys
          .into_iter()
          .map(|key| (key.clone(), canonical(&map[key])))
          .collect(),
      )
    },
    Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
    other => other.clone(),
  }
}
