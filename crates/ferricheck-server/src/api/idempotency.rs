//! `Idempotency-Key` (draft-ietf-httpapi-idempotency-key-header) on the
//! requests that start work or create something, so a client that timed
//! out and retries does not run a batch twice or create a second check.
//!
//! The first request with a key runs and, when it succeeds, its answer is
//! kept for 24 hours; the same key with the same request gets that answer
//! back (marked `Idempotent-Replayed: true`) without running again. The
//! same key with a different request is refused with 422, and one sent
//! while the first is still running with 409. A request that fails is not
//! kept, so it can be retried with its key: these handlers write nothing
//! unless they succeed. Keys belong to one credential (an API key, or a
//! user's sessions) in one organization.

use axum::body::{Body, Bytes};
use axum::extract::{FromRequestParts, MatchedPath, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::api::confirm::canonical;
use crate::auth::OrgAccess;
use crate::error::{ApiError, ErrorBody, ErrorDetail};
use crate::extract::Json;
use crate::state::AppState;

pub const HEADER: HeaderName = HeaderName::from_static("idempotency-key");
pub const REPLAYED: HeaderName = HeaderName::from_static("idempotent-replayed");

/// The `POST` routes that honour a key, as the router names them.
pub const ROUTES: [&str; 9] = [
  "/api/v1/orgs/{org}/projects/{project}/checks",
  "/api/v1/orgs/{org}/projects/{project}/checks/{id}/run",
  "/api/v1/orgs/{org}/projects/{project}/checks/test",
  "/api/v1/orgs/{org}/projects/{project}/batches",
  "/api/v1/orgs/{org}/projects/{project}/agent-runs",
  "/api/v1/orgs/{org}/projects/{project}/deploy",
  "/api/v1/orgs/{org}/projects/{project}/incidents",
  "/api/v1/orgs/{org}/projects/{project}/suite-runs",
  "/api/v1/orgs/{org}/projects/{project}/sessions",
];

const MAX_KEY_LENGTH: usize = 255;
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
/// Larger answers are passed through without being kept.
const MAX_STORED_BYTES: usize = 4 * 1024 * 1024;

enum Claim {
  /// This request holds the key and runs.
  Run,
  /// An earlier request with the key finished; its answer is replayed.
  Replay {
    status: i16,
    content_type: Option<String>,
    body: Vec<u8>,
  },
  Mismatch,
  InFlight,
  /// The row went away between the claim and the read: try again.
  Gone,
}

struct Slot {
  org: Uuid,
  principal: Uuid,
  key: String,
}

/// The middleware, layered over the API's routes; requests to other routes
/// or without the header pass straight through.
pub async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
  let covered = request.method() == Method::POST
    && request
      .extensions()
      .get::<MatchedPath>()
      .is_some_and(|path| ROUTES.contains(&path.as_str()));
  let Some(raw) = request.headers().get(HEADER).filter(|_| covered) else {
    return next.run(request).await;
  };
  let key = match parse_key(raw) {
    Ok(key) => key,
    Err(message) => return refuse(StatusCode::BAD_REQUEST, "bad_request", message),
  };
  let (mut parts, body) = request.into_parts();
  let access = match OrgAccess::from_request_parts(&mut parts, &state).await {
    Ok(access) => access,
    Err(error) => return error.into_response(),
  };
  let principal = match &access.actor {
    crate::auth::Actor::ApiKey { key_id, .. } => *key_id,
    crate::auth::Actor::Agent { grant_id, .. } => *grant_id,
    crate::auth::Actor::User { user_id, .. } => *user_id,
    crate::auth::Actor::Share { link_id, .. } => *link_id,
  };
  let Ok(bytes) = axum::body::to_bytes(body, MAX_REQUEST_BYTES).await else {
    return refuse(
      StatusCode::PAYLOAD_TOO_LARGE,
      "bad_request",
      "the request body is larger than 1 MiB".to_owned(),
    );
  };
  let fingerprint = fingerprint(&parts.method, parts.uri.path(), &bytes);
  let slot = Slot {
    org: access.org_id,
    principal,
    key,
  };
  for _ in 0..3 {
    match claim(&state, &slot, &fingerprint).await {
      Ok(Claim::Run) => return run(state, slot, Request::from_parts(parts, Body::from(bytes)), next).await,
      Ok(Claim::Replay {
        status,
        content_type,
        body,
      }) => return replay(status, content_type.as_deref(), body),
      Ok(Claim::Mismatch) => {
        return refuse(
          StatusCode::UNPROCESSABLE_ENTITY,
          "idempotency_key_reused",
          "this Idempotency-Key was already used for a different request; use a new key for a new request".to_owned(),
        );
      },
      Ok(Claim::InFlight) => {
        return refuse(
          StatusCode::CONFLICT,
          "idempotency_key_in_flight",
          "a request with this Idempotency-Key is still running; retry in a moment for its answer".to_owned(),
        );
      },
      Ok(Claim::Gone) => {},
      Err(error) => return ApiError::from(error).into_response(),
    }
  }
  refuse(
    StatusCode::CONFLICT,
    "idempotency_key_in_flight",
    "a request with this Idempotency-Key is changing state; retry in a moment".to_owned(),
  )
}

/// An sf-string (`"abc"`) as the draft writes it, or the bare token most
/// clients send.
fn parse_key(raw: &HeaderValue) -> Result<String, String> {
  let text = raw
    .to_str()
    .map_err(|_| "Idempotency-Key must be printable ASCII".to_owned())?
    .trim();
  let key = text
    .strip_prefix('"')
    .and_then(|rest| rest.strip_suffix('"'))
    .unwrap_or(text);
  if key.is_empty() || key.len() > MAX_KEY_LENGTH || !key.bytes().all(|b| b.is_ascii_graphic() && b != b'"') {
    return Err(format!(
      "Idempotency-Key must be 1 to {MAX_KEY_LENGTH} printable characters, such as a UUID"
    ));
  }
  Ok(key.to_owned())
}

/// The method, path and body. A JSON body is compared by content, and its
/// `confirmation` token is left out: it authorizes the request rather than
/// describing it, so a confirmed retry is the same request.
fn fingerprint(method: &Method, path: &str, body: &[u8]) -> Vec<u8> {
  let content = match serde_json::from_slice::<Value>(body) {
    Ok(mut value) => {
      if let Some(map) = value.as_object_mut() {
        map.remove("confirmation");
      }
      canonical(&value).to_string().into_bytes()
    },
    Err(_) => body.to_vec(),
  };
  let mut hash = Sha256::new();
  hash.update(method.as_str().as_bytes());
  hash.update([0]);
  hash.update(path.as_bytes());
  hash.update([0]);
  hash.update(&content);
  hash.finalize().to_vec()
}

async fn claim(state: &AppState, slot: &Slot, fingerprint: &[u8]) -> sqlx::Result<Claim> {
  // An expired row, or one whose request died holding it, is taken over;
  // the five-minute lease outlasts any request the API serves.
  let claimed = sqlx::query_scalar!(
    r#"INSERT INTO idempotency_keys (org_id, principal, key, fingerprint, locked_until, expires_at)
       VALUES ($1, $2, $3, $4, now() + interval '5 minutes', now() + interval '24 hours')
       ON CONFLICT (org_id, principal, key) DO UPDATE
         SET fingerprint = EXCLUDED.fingerprint, status = NULL, content_type = NULL, body = NULL,
             locked_until = EXCLUDED.locked_until, created_at = now(), expires_at = EXCLUDED.expires_at
         WHERE idempotency_keys.expires_at <= now()
            OR (idempotency_keys.status IS NULL AND idempotency_keys.locked_until <= now()
                AND idempotency_keys.fingerprint = EXCLUDED.fingerprint)
       RETURNING true AS "claimed!""#,
    slot.org,
    slot.principal,
    slot.key,
    fingerprint,
  )
  .fetch_optional(&state.db)
  .await?;
  if claimed.is_some() {
    return Ok(Claim::Run);
  }
  let Some(row) = sqlx::query!(
    "SELECT fingerprint, status, content_type, body FROM idempotency_keys
     WHERE org_id = $1 AND principal = $2 AND key = $3",
    slot.org,
    slot.principal,
    slot.key,
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(Claim::Gone);
  };
  Ok(if row.fingerprint != fingerprint {
    Claim::Mismatch
  } else if let Some(status) = row.status {
    Claim::Replay {
      status,
      content_type: row.content_type,
      body: row.body.unwrap_or_default(),
    }
  } else {
    Claim::InFlight
  })
}

/// Runs the request on its own task, so a client that hangs up mid-request
/// still leaves its answer for the retry instead of a held key.
async fn run(state: AppState, slot: Slot, request: Request, next: Next) -> Response {
  let task = tokio::spawn(async move {
    let response = next.run(request).await;
    settle(&state, &slot, response).await
  });
  task.await.unwrap_or_else(|error| {
    tracing::error!(%error, "an idempotent request panicked");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
  })
}

async fn settle(state: &AppState, slot: &Slot, response: Response) -> Response {
  let (parts, body) = response.into_parts();
  if !parts.status.is_success() {
    release(state, slot).await;
    return Response::from_parts(parts, body);
  }
  let bytes: Bytes = match axum::body::to_bytes(body, usize::MAX).await {
    Ok(bytes) if bytes.len() <= MAX_STORED_BYTES => bytes,
    Ok(bytes) => {
      release(state, slot).await;
      return Response::from_parts(parts, Body::from(bytes));
    },
    Err(error) => {
      release(state, slot).await;
      tracing::warn!(%error, "reading an idempotent answer failed");
      return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    },
  };
  let content_type = parts
    .headers
    .get(header::CONTENT_TYPE)
    .and_then(|value| value.to_str().ok())
    .map(str::to_owned);
  let stored = sqlx::query!(
    "UPDATE idempotency_keys SET status = $4, content_type = $5, body = $6, locked_until = NULL
     WHERE org_id = $1 AND principal = $2 AND key = $3",
    slot.org,
    slot.principal,
    slot.key,
    i16::try_from(parts.status.as_u16()).unwrap_or(200),
    content_type,
    bytes.as_ref(),
  )
  .execute(&state.db)
  .await;
  if let Err(error) = stored {
    tracing::warn!(%error, "keeping an idempotent answer failed");
  }
  Response::from_parts(parts, Body::from(bytes))
}

/// Frees the key of a request that failed, so it can be retried.
async fn release(state: &AppState, slot: &Slot) {
  let released = sqlx::query!(
    "DELETE FROM idempotency_keys WHERE org_id = $1 AND principal = $2 AND key = $3 AND status IS NULL",
    slot.org,
    slot.principal,
    slot.key,
  )
  .execute(&state.db)
  .await;
  if let Err(error) = released {
    tracing::warn!(%error, "releasing an idempotency key failed");
  }
}

fn replay(status: i16, content_type: Option<&str>, body: Vec<u8>) -> Response {
  let status = u16::try_from(status)
    .ok()
    .and_then(|code| StatusCode::from_u16(code).ok())
    .unwrap_or(StatusCode::OK);
  let mut headers = HeaderMap::new();
  if let Some(value) = content_type.and_then(|value| HeaderValue::from_str(value).ok()) {
    headers.insert(header::CONTENT_TYPE, value);
  }
  headers.insert(REPLAYED, HeaderValue::from_static("true"));
  (status, headers, body).into_response()
}

fn refuse(status: StatusCode, code: &'static str, message: String) -> Response {
  (
    status,
    Json(ErrorBody {
      error: ErrorDetail {
        code,
        message,
        field: None,
        confirmation: None,
        scope: None,
      },
    }),
  )
    .into_response()
}

/// Deletes expired keys in batches, sharing the work between replicas.
pub async fn sweep(state: &AppState) -> sqlx::Result<u64> {
  let mut deleted = 0;
  loop {
    let batch = sqlx::query!(
      "DELETE FROM idempotency_keys WHERE (org_id, principal, key) IN (
         SELECT org_id, principal, key FROM idempotency_keys WHERE expires_at <= now()
         LIMIT 1000 FOR UPDATE SKIP LOCKED)"
    )
    .execute(&state.db)
    .await?
    .rows_affected();
    deleted += batch;
    if batch < 1000 {
      return Ok(deleted);
    }
  }
}

/// Declares the header on the routes that honour it.
pub fn document(doc: &mut utoipa::openapi::OpenApi) {
  use utoipa::openapi::path::{ParameterBuilder, ParameterIn};
  use utoipa::openapi::{ObjectBuilder, Required, Type};
  for route in ROUTES {
    let Some(operation) = doc.paths.paths.get_mut(route).and_then(|item| item.post.as_mut()) else {
      continue;
    };
    let parameter = ParameterBuilder::new()
      .name("Idempotency-Key")
      .parameter_in(ParameterIn::Header)
      .required(Required::False)
      .description(Some(
        "Any unique string up to 255 characters (a UUID). A retry with the same key and body within 24 hours \
         returns the first answer without repeating the request; the same key with a different body is \
         refused with 422, and one sent while the first is running with 409.",
      ))
      .schema(Some(
        ObjectBuilder::new()
          .schema_type(Type::String)
          .max_length(Some(MAX_KEY_LENGTH)),
      ))
      .build();
    operation.parameters.get_or_insert_default().push(parameter.into());
  }
}

#[cfg(test)]
mod tests {
  use axum::http::{HeaderValue, Method};

  use super::{ROUTES, fingerprint, parse_key};

  #[test]
  fn keys_are_sf_strings_or_bare_tokens() {
    assert_eq!(parse_key(&HeaderValue::from_static("abc-1")).unwrap(), "abc-1");
    assert_eq!(parse_key(&HeaderValue::from_static("\"abc-1\"")).unwrap(), "abc-1");
    assert!(parse_key(&HeaderValue::from_static("\"\"")).is_err());
    assert!(parse_key(&HeaderValue::from_static("has space")).is_err());
    assert!(parse_key(&HeaderValue::from_str(&"k".repeat(256)).unwrap()).is_err());
  }

  #[test]
  fn fingerprints_follow_content_not_layout() {
    let path = "/api/v1/orgs/acme/projects/web/deploy";
    let plain = fingerprint(&Method::POST, path, br#"{"project":"web","checks":[]}"#);
    let spaced = fingerprint(&Method::POST, path, br#"{ "checks": [], "project": "web" }"#);
    let confirmed = fingerprint(
      &Method::POST,
      path,
      br#"{"project":"web","checks":[],"confirmation":"fcc_x"}"#,
    );
    let other = fingerprint(&Method::POST, path, br#"{"project":"api","checks":[]}"#);
    assert_eq!(plain, spaced);
    assert_eq!(plain, confirmed, "a confirmation does not make a new request");
    assert_ne!(plain, other);
    assert_ne!(
      plain,
      fingerprint(&Method::POST, "/api/v1/orgs/acme/projects/web/batches", b"{}")
    );
  }

  #[test]
  fn every_keyed_route_is_a_documented_post() {
    let doc = serde_json::to_value(crate::api::openapi()).unwrap();
    for route in ROUTES {
      let parameters = doc["paths"][route]["post"]["parameters"]
        .as_array()
        .unwrap_or_else(|| panic!("{route} is not a POST route"));
      assert!(
        parameters
          .iter()
          .any(|p| p["name"] == "Idempotency-Key" && p["in"] == "header"),
        "{route} does not declare Idempotency-Key"
      );
    }
  }
}
