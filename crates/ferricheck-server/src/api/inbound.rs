//! What an incident tool sends back: someone acknowledged or resolved, in
//! `PagerDuty`, Jira Service Management or incident.io, the alert a channel
//! opened there. Each is verified the way the tool signs (`PagerDuty`'s
//! `X-PagerDuty-Signature`, incident.io's Standard Webhooks headers, and
//! for JSM, whose outgoing webhooks are not signed, a bearer token the
//! integration sends as a header), then matched to the incident by the
//! key the channel gave the alert. The tool is not told back what it said.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::{audit, incidents};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Json, Path};
use crate::notify::channels::ChannelConfig;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new().routes(routes!(receive))
}

/// How far a Standard Webhooks timestamp may be from now.
const TOLERANCE_SECONDS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
  Acknowledge,
  Resolve,
}

/// What a tool's request says happened, once it is known to be the tool's.
#[derive(Debug, PartialEq, Eq)]
pub struct Said {
  pub action: Action,
  /// The key the channel gave the alert there.
  pub key: String,
  /// Who did it there, when the tool says.
  pub by: Option<String>,
}

fn hmac_matches(key: &[u8], parts: &[&[u8]], candidate: &[u8]) -> bool {
  let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
    return false;
  };
  for part in parts {
    mac.update(part);
  }
  mac.verify_slice(candidate).is_ok()
}

fn header<'h>(headers: &'h HeaderMap, name: &str) -> Option<&'h str> {
  headers.get(name).and_then(|value| value.to_str().ok())
}

fn text(value: &Value) -> Option<String> {
  value.as_str().map(str::to_owned).filter(|s| !s.is_empty())
}

/// `PagerDuty` v3: `v1=<hex>` signatures, comma separated while a secret
/// rotates, each the HMAC-SHA256 of the raw body.
pub fn pagerduty(secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<Option<Said>, &'static str> {
  let signatures = header(headers, "x-pagerduty-signature").ok_or("no X-PagerDuty-Signature header")?;
  let signed = signatures
    .split(',')
    .filter_map(|part| part.trim().strip_prefix("v1="))
    .filter_map(|hex_sig| hex::decode(hex_sig).ok())
    .any(|sig| hmac_matches(secret.as_bytes(), &[body], &sig));
  if !signed {
    return Err("the signature does not match the channel's signing secret");
  }
  let payload: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
  let event = &payload["event"];
  let action = match event["event_type"].as_str() {
    Some("incident.acknowledged") => Action::Acknowledge,
    Some("incident.resolved") => Action::Resolve,
    _ => return Ok(None),
  };
  Ok(text(&event["data"]["incident_key"]).map(|key| Said {
    action,
    key,
    by: text(&event["agent"]["summary"]),
  }))
}

/// JSM's outgoing webhook, sending the channel's secret as
/// `Authorization: Bearer <secret>`.
pub fn jsm(secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<Option<Said>, &'static str> {
  let given = header(headers, "authorization")
    .and_then(|value| value.strip_prefix("Bearer "))
    .ok_or("no Authorization: Bearer header")?;
  // Comparing MACs of both rather than the strings keeps the time taken
  // independent of how much of the token matches.
  let expected = {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"jsm").unwrap_or_else(|_| unreachable!());
    mac.update(secret.trim().as_bytes());
    mac.finalize().into_bytes()
  };
  if !hmac_matches(b"jsm", &[given.trim().as_bytes()], &expected) {
    return Err("the bearer token is not the channel's signing secret");
  }
  let payload: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
  let action = match payload["action"].as_str() {
    Some("Acknowledge") => Action::Acknowledge,
    Some("Close") => Action::Resolve,
    _ => return Ok(None),
  };
  Ok(text(&payload["alert"]["alias"]).map(|key| Said {
    action,
    key,
    by: text(&payload["alert"]["username"]),
  }))
}

/// incident.io, signed as Standard Webhooks: `v1,<base64>` per secret over
/// `"<webhook-id>.<webhook-timestamp>.<body>"`, with a `whsec_` secret.
pub fn incident_io(secret: &str, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Option<Said>, &'static str> {
  let id = header(headers, "webhook-id").ok_or("no webhook-id header")?;
  let stamp = header(headers, "webhook-timestamp").ok_or("no webhook-timestamp header")?;
  let at: i64 = stamp.parse().map_err(|_| "webhook-timestamp is not a time")?;
  if (now - at).abs() > TOLERANCE_SECONDS {
    return Err("webhook-timestamp is too far from now");
  }
  let key = secret
    .trim()
    .strip_prefix("whsec_")
    .and_then(|encoded| STANDARD.decode(encoded).ok())
    .unwrap_or_else(|| secret.trim().as_bytes().to_vec());
  let signed = header(headers, "webhook-signature")
    .ok_or("no webhook-signature header")?
    .split(' ')
    .filter_map(|part| part.strip_prefix("v1,"))
    .filter_map(|encoded| STANDARD.decode(encoded).ok())
    .any(|sig| hmac_matches(&key, &[id.as_bytes(), b".", stamp.as_bytes(), b".", body], &sig));
  if !signed {
    return Err("the signature does not match the channel's signing secret");
  }
  let payload: Value = serde_json::from_slice(body).map_err(|_| "the body is not JSON")?;
  let kind = payload["event_type"].as_str().unwrap_or_default();
  let data = &payload[kind];
  Ok(match kind {
    "public_escalation.escalation_status_updated_v1" | "private_escalation.escalation_status_updated_v1"
      if data["escalation"]["status"] == "acked" =>
    {
      data["escalation"]["related_alerts"]
        .as_array()
        .and_then(|alerts| alerts.iter().find_map(|alert| text(&alert["deduplication_key"])))
        .map(|key| Said {
          action: Action::Acknowledge,
          key,
          by: text(&data["actor"]["user"]["name"]),
        })
    },
    "public_alert.alert_resolved_v1" | "private_alert.alert_resolved_v1" => {
      text(&data["deduplication_key"]).map(|key| Said {
        action: Action::Resolve,
        key,
        by: None,
      })
    },
    _ => None,
  })
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Received {
  /// What it did: `acknowledged`, `resolved`, or `ignored` for an event it
  /// does not act on, an alert it did not open, or an incident already
  /// past that.
  pub outcome: String,
}

fn ignored() -> Json<Received> {
  Json(Received {
    outcome: "ignored".to_owned(),
  })
}

/// Receive an incident tool's event.
///
/// Receives what `PagerDuty`, Jira Service Management or incident.io sends
/// back for the alerts a channel opened there. Answers 401 to a request it
/// cannot verify, and 200 to the rest, so the tool does not retry an event
/// it has no use for.
#[utoipa::path(post, path = "/api/v1/inbound/{channel}", tag = "alerting", params(("channel" = Uuid, Path)),
  request_body(content = Object, description = "The tool's own webhook body, as it signed it"),
  responses((status = 200, body = Received), (status = 401), (status = 404)))]
async fn receive(
  State(state): State<AppState>,
  Path(channel): Path<Uuid>,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<(StatusCode, Json<Received>)> {
  let row = sqlx::query!(
    "SELECT org_id, name, config FROM alert_channels WHERE id = $1 AND deleted_at IS NULL",
    channel
  )
  .fetch_optional(&state.db)
  .await?
  .ok_or(ApiError::NotFound("channel"))?;
  let config: ChannelConfig = state
    .keys
    .open_json(row.org_id, crate::crypto::Purpose::Channel, &row.config)
    .await?;
  let secret = config.inbound_secret().ok_or(ApiError::NotFound("channel"))?;
  let (said, tool) = match &config {
    ChannelConfig::Pagerduty { .. } => (pagerduty(secret, &headers, &body), "PagerDuty"),
    ChannelConfig::Jsm { .. } => (jsm(secret, &headers, &body), "Jira Service Management"),
    ChannelConfig::IncidentIo { .. } => (
      incident_io(secret, &headers, &body, chrono::Utc::now().timestamp()),
      "incident.io",
    ),
    _ => return Err(ApiError::NotFound("channel")),
  };
  let said = said.map_err(|why| ApiError::InvalidToken(why.to_owned()))?;
  sqlx::query!("UPDATE alert_channels SET inbound_at = now() WHERE id = $1", channel)
    .execute(&state.db)
    .await?;
  let Some(said) = said else {
    return Ok((StatusCode::OK, ignored()));
  };
  let Ok(incident) = said.key.parse::<Uuid>() else {
    return Ok((StatusCode::OK, ignored()));
  };
  let mut tx = state.db.begin().await?;
  let status = sqlx::query_scalar!(
    "SELECT status FROM incidents WHERE id = $1 AND org_id = $2 FOR UPDATE",
    incident,
    row.org_id
  )
  .fetch_optional(&mut *tx)
  .await?;
  let due = match (said.action, status.as_deref()) {
    (Action::Acknowledge, Some("open")) => "acknowledged",
    (Action::Resolve, Some("open" | "acknowledged")) => "resolved",
    _ => return Ok((StatusCode::OK, ignored())),
  };
  let actor = audit::Actor {
    user: None,
    key: None,
    method: "inbound",
    client: None,
  };
  let note = match &said.by {
    Some(by) => format!("In {tool}, by {by}"),
    None => format!("In {tool}"),
  };
  match said.action {
    Action::Acknowledge => {
      incidents::acknowledge(&mut tx, incident, &actor).await?;
      // The entry it just made carries no author: say where it came from.
      sqlx::query!(
        "UPDATE incident_events SET body = $2
         WHERE incident_id = $1 AND kind = 'acknowledged' AND author_id IS NULL AND coalesce(body, '') = ''
           AND created_at = now()",
        incident,
        note,
      )
      .execute(&mut *tx)
      .await?;
    },
    Action::Resolve => incidents::resolve(&mut tx, incident, &actor, &note, incidents::Resolution::Fixed).await?,
  }
  sqlx::query!(
    "UPDATE notifications SET status = 'not_sent', response_excerpt = $3
     WHERE incident_id = $1 AND channel_id = $2 AND event = $4 AND status = 'pending' AND attempts = 0",
    incident,
    channel,
    format!("{tool} said so first"),
    due,
  )
  .execute(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok((
    StatusCode::OK,
    Json(Received {
      outcome: due.to_owned(),
    }),
  ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::http::HeaderValue;

  fn signed(name: &'static str, value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(name, HeaderValue::from_str(value).unwrap());
    headers
  }

  #[test]
  fn pagerduty_signatures_are_checked_against_every_v1() {
    let body = br#"{"event":{"event_type":"incident.acknowledged","agent":{"summary":"Ana Example"},
      "data":{"incident_key":"0190b2a4-7c1e-7d3a-9f00-000000000001"}}}"#;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"pd secret").unwrap();
    mac.update(body);
    let good = hex::encode(mac.finalize().into_bytes());
    let headers = signed("x-pagerduty-signature", &format!("v1=00ff,v1={good}"));
    assert_eq!(
      pagerduty("pd secret", &headers, body).unwrap(),
      Some(Said {
        action: Action::Acknowledge,
        key: "0190b2a4-7c1e-7d3a-9f00-000000000001".to_owned(),
        by: Some("Ana Example".to_owned()),
      })
    );
    assert!(pagerduty("another secret", &headers, body).is_err());
  }

  #[test]
  fn incident_io_checks_the_signature_and_the_time() {
    let secret = format!("whsec_{}", STANDARD.encode([5_u8; 24]));
    let body = br#"{"event_type":"public_alert.alert_resolved_v1",
      "public_alert.alert_resolved_v1":{"deduplication_key":"k1"}}"#;
    let signature = crate::notify::deliver::standard_signature(&[&secret], "msg_1", 1_000, body);
    let mut headers = signed("webhook-signature", &signature);
    headers.insert("webhook-id", HeaderValue::from_static("msg_1"));
    headers.insert("webhook-timestamp", HeaderValue::from_static("1000"));
    assert_eq!(
      incident_io(&secret, &headers, body, 1_100)
        .unwrap()
        .map(|said| said.action),
      Some(Action::Resolve)
    );
    assert!(
      incident_io(&secret, &headers, body, 2_000).is_err(),
      "a replay later is refused"
    );
  }

  #[test]
  fn jsm_takes_the_secret_as_a_bearer_token() {
    let body = br#"{"action":"Close","alert":{"alias":"k2","username":"ana@example.com"}}"#;
    let headers = signed("authorization", "Bearer a long shared secret");
    assert_eq!(
      jsm("a long shared secret", &headers, body)
        .unwrap()
        .map(|said| said.action),
      Some(Action::Resolve)
    );
    assert!(jsm("a different secret", &headers, body).is_err());
  }
}
