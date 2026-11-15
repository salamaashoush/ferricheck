//! What Twilio sends back about pages: a texted reply to the paging number
//! (an acknowledgement by the page's code, or STOP and START), the key
//! pressed in a page's call, and each text's and call's status. Every
//! request must carry Twilio's signature over the URL it called, which is
//! the public URL this server gave it, and its form.

use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::api::{audit, incidents, respond};
use crate::error::{ApiError, ApiResult};
use crate::events::EventKind;
use crate::extract::Path;
use crate::notify::phone::opted_out;
use crate::phone::Reply;
use crate::state::AppState;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(incoming))
    .routes(routes!(keypress))
    .routes(routes!(status))
}

const TEXT_FAILURES: [&str; 2] = ["failed", "undelivered"];
const CALL_FAILURES: [&str; 4] = ["busy", "no-answer", "failed", "canceled"];

/// The request's form, once its signature is Twilio's.
fn verified(state: &AppState, uri: &OriginalUri, headers: &HeaderMap, body: &[u8]) -> ApiResult<Vec<(String, String)>> {
  let twilio = state.twilio.as_ref().ok_or(ApiError::NotFound("route"))?;
  let params: Vec<(String, String)> = url::form_urlencoded::parse(body).into_owned().collect();
  let path = uri.0.path_and_query().map_or("/", |p| p.as_str());
  let signature = headers
    .get("x-twilio-signature")
    .and_then(|value| value.to_str().ok())
    .ok_or(ApiError::Forbidden("the request carries no Twilio signature"))?;
  if !twilio.verifies(&state.config.link(path), &params, signature) {
    return Err(ApiError::Forbidden("the request is not signed by Twilio"));
  }
  Ok(params)
}

fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
  params
    .iter()
    .find(|(key, _)| key == name)
    .map(|(_, value)| value.as_str())
}

fn twiml(body: String) -> Response {
  ([(header::CONTENT_TYPE, "text/xml; charset=utf-8")], body).into_response()
}

/// Acknowledges the incident a page was for, as the person paged while they
/// may still respond in its project. Says what happened.
async fn acknowledge(state: &AppState, page: Uuid, user: Uuid) -> ApiResult<String> {
  let found = sqlx::query!(
    "SELECT i.id, i.org_id, i.project_id, i.status, i.title FROM phone_pages p JOIN incidents i ON i.id = p.incident_id
     WHERE p.id = $1",
    page
  )
  .fetch_one(&state.db)
  .await?;
  if found.status != "open" {
    return Ok(format!("Already {}: {}", found.status, found.title));
  }
  respond::may_respond(state, found.org_id, found.project_id, user).await?;
  let actor = audit::Actor {
    user: Some(user),
    key: None,
    method: "phone",
    client: None,
  };
  let mut tx = state.db.begin().await?;
  incidents::acknowledge(&mut tx, found.id, &actor).await?;
  tx.commit().await?;
  Ok(format!("Acknowledged: {}", found.title))
}

/// A text to the paging number.
///
/// Twilio's incoming message webhook for the number pages come from. A
/// reply carrying a page's code, or ACK for the latest page, acknowledges
/// its incident; STOP and START stop and resume texts to the number.
#[utoipa::path(post, path = "/api/v1/twilio/sms", tag = "incidents",
  request_body(content = String, content_type = "application/x-www-form-urlencoded"),
  responses((status = 200, description = "TwiML", content_type = "text/xml"), (status = 403)))]
async fn incoming(
  State(state): State<AppState>,
  uri: OriginalUri,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<Response> {
  let params = verified(&state, &uri, &headers, &body)?;
  let Some(number) = param(&params, "From").and_then(crate::phone::normalize) else {
    return Ok(twiml(crate::phone::message(None)));
  };
  let opt_out = param(&params, "OptOutType");
  let said = crate::phone::reply(param(&params, "Body").unwrap_or_default(), opt_out);
  match said {
    Reply::Stop => {
      opted_out(&state, &number, true).await?;
      return Ok(twiml(crate::phone::message(None)));
    },
    Reply::Start => {
      opted_out(&state, &number, false).await?;
      return Ok(twiml(crate::phone::message(None)));
    },
    Reply::Help if opt_out.is_some() => return Ok(twiml(crate::phone::message(None))),
    _ => {},
  }
  let Some(user) = sqlx::query_scalar!(
    "SELECT user_id FROM phone_numbers WHERE number = $1 AND verified_at IS NOT NULL",
    number
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(twiml(crate::phone::message(None)));
  };
  let answer = match said {
    Reply::Acknowledge(code) => {
      let page = sqlx::query_scalar!(
        "SELECT p.id FROM phone_pages p JOIN incidents i ON i.id = p.incident_id
         WHERE p.user_id = $1 AND p.kind = 'sms' AND ($2::text IS NULL OR p.ack_code = $2)
           AND p.created_at > now() - interval '1 day'
         ORDER BY (i.status = 'open') DESC, p.created_at DESC LIMIT 1",
        user,
        code,
      )
      .fetch_optional(&state.db)
      .await?;
      match page {
        Some(page) => match acknowledge(&state, page, user).await {
          Ok(said) => said,
          Err(ApiError::Forbidden(why)) => format!("Not acknowledged: {why}"),
          Err(error) => return Err(error),
        },
        None => "No page of yours from the last day has that code.".to_owned(),
      }
    },
    _ => "ferricheck pages you here. Reply with a page's code to acknowledge it, or STOP to stop texts.".to_owned(),
  };
  Ok(twiml(crate::phone::message(Some(&answer))))
}

/// A key pressed in a page's call.
///
/// The action of the page's `<Gather>`: 1 acknowledges the incident.
#[utoipa::path(post, path = "/api/v1/twilio/pages/{id}/voice", tag = "incidents", params(("id" = Uuid, Path)),
  request_body(content = String, content_type = "application/x-www-form-urlencoded"),
  responses((status = 200, description = "TwiML", content_type = "text/xml"), (status = 403), (status = 404)))]
async fn keypress(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  uri: OriginalUri,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<Response> {
  let params = verified(&state, &uri, &headers, &body)?;
  let page = sqlx::query!(
    "SELECT user_id, sid FROM phone_pages WHERE id = $1 AND kind = 'voice'",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|page| page.sid.as_deref().is_some() && page.sid.as_deref() == param(&params, "CallSid"))
  .ok_or(ApiError::NotFound("page"))?;
  if param(&params, "Digits") != Some("1") {
    return Ok(twiml(crate::phone::say(
      "That was not 1, so the incident is not acknowledged. Goodbye.",
    )));
  }
  let said = match acknowledge(&state, id, page.user_id).await {
    Ok(said) => said,
    Err(ApiError::Forbidden(why)) => format!("Not acknowledged: {why}"),
    Err(error) => return Err(error),
  };
  Ok(twiml(crate::phone::say(&format!("{said}. Goodbye."))))
}

/// A page's text or call changed status.
///
/// Twilio's status callback for a text or a call that paged someone. A text
/// that was not delivered or a call nobody took goes on the incident's
/// timeline.
#[utoipa::path(post, path = "/api/v1/twilio/pages/{id}/status", tag = "incidents", params(("id" = Uuid, Path)),
  request_body(content = String, content_type = "application/x-www-form-urlencoded"),
  responses((status = 204), (status = 403), (status = 404)))]
async fn status(
  State(state): State<AppState>,
  Path(id): Path<Uuid>,
  uri: OriginalUri,
  headers: HeaderMap,
  body: Bytes,
) -> ApiResult<StatusCode> {
  let params = verified(&state, &uri, &headers, &body)?;
  let sid = param(&params, "MessageSid").or_else(|| param(&params, "CallSid"));
  let page = sqlx::query!(
    "SELECT p.kind, p.status, p.sid, p.number, p.notification_id, p.incident_id, p.org_id, i.project_id, u.name
     FROM phone_pages p JOIN incidents i ON i.id = p.incident_id JOIN users u ON u.id = p.user_id WHERE p.id = $1",
    id
  )
  .fetch_optional(&state.db)
  .await?
  .filter(|page| page.sid.is_some() && page.sid.as_deref() == sid)
  .ok_or(ApiError::NotFound("page"))?;
  let Some(reported) = param(&params, "MessageStatus").or_else(|| param(&params, "CallStatus")) else {
    return Ok(StatusCode::NO_CONTENT);
  };
  let error = param(&params, "ErrorCode").filter(|code| !code.is_empty() && *code != "0");
  let failures: &[&str] = if page.kind == "voice" {
    &CALL_FAILURES
  } else {
    &TEXT_FAILURES
  };
  let failed = failures.contains(&reported);
  // Callbacks can arrive out of order; a failure already recorded stays.
  if failures.contains(&page.status.as_str()) {
    return Ok(StatusCode::NO_CONTENT);
  }
  let mut tx = state.db.begin().await?;
  sqlx::query!(
    "UPDATE phone_pages SET status = $2, error_code = coalesce($3, error_code), updated_at = now() WHERE id = $1",
    id,
    reported,
    error,
  )
  .execute(&mut *tx)
  .await?;
  let way = if page.kind == "voice" { "call" } else { "text" };
  if failed {
    let why = error.map_or_else(
      || reported.to_owned(),
      |code| format!("{reported} (Twilio error {code})"),
    );
    sqlx::query!(
      "INSERT INTO incident_events (incident_id, kind, body) VALUES ($1, 'page_failed', $2)",
      page.incident_id,
      format!("{} did not get the page by {way}: {why}", page.name),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
      "UPDATE notifications SET status = 'failed', last_error = $2 WHERE id = $1",
      page.notification_id,
      format!("Twilio: {why}"),
    )
    .execute(&mut *tx)
    .await?;
  } else if !failed {
    sqlx::query!(
      "UPDATE notifications SET response_excerpt = $2 WHERE id = $1",
      page.notification_id,
      format!("Twilio {way} {reported}"),
    )
    .execute(&mut *tx)
    .await?;
  }
  crate::events::publish(
    &mut *tx,
    page.org_id,
    Some(page.project_id),
    EventKind::IncidentUpdated,
    json!({ "incidentId": page.incident_id }),
  )
  .await?;
  tx.commit().await?;
  if error == Some(&crate::phone::UNSUBSCRIBED.to_string()[..]) {
    opted_out(&state, &page.number, true).await?;
  }
  Ok(StatusCode::NO_CONTENT)
}
