//! A page to a person by text or call. Each becomes a `phone_pages` row
//! before Twilio is asked, which counts against the organization's
//! monthly allowance once and carries the code a reply acknowledges with;
//! a retry of the same notification reuses it. Twilio's status callbacks
//! and the reply or key that acknowledges arrive at `api::twilio`.

use chrono::Datelike;
use rand::RngExt;
use uuid::Uuid;

use super::channels::Message;
use super::deliver::{Failure, Receipt};
use crate::state::AppState;

/// The notification a page is for.
pub struct Page<'a> {
  pub notification: Uuid,
  pub org: Uuid,
  pub incident: Uuid,
  pub user: Uuid,
  /// `sms` or `voice`.
  pub kind: &'a str,
}

pub enum Outcome {
  Sent(Result<Receipt, Failure>),
  /// The organization's texts and calls for the month are used up.
  OverAllowance,
}

fn failed(message: impl Into<String>) -> Failure {
  Failure {
    receipt: Receipt::default(),
    message: message.into(),
    gone: false,
    retry_after: None,
  }
}

/// Paging events ask for an acknowledgement; the rest only tell.
fn pages(event: &str) -> bool {
  matches!(event, "opened" | "escalated" | "reminder")
}

fn clipped(text: &str, most: usize) -> String {
  if text.chars().count() <= most {
    text.to_owned()
  } else {
    format!("{}...", text.chars().take(most).collect::<String>())
  }
}

fn place(message: &Message) -> String {
  message.project.as_deref().map_or_else(
    || message.organization.clone(),
    |p| format!("{p}, {}", message.organization),
  )
}

/// The text a page sends.
#[must_use]
pub fn text_of(message: &Message, code: &str) -> String {
  let title = clipped(&message.title, 200);
  let link = message.respond_url.as_deref().unwrap_or(&message.url);
  if message.event == "acknowledged" {
    format!("ferricheck: acknowledged, {title} ({})", place(message))
  } else if message.is_resolved() {
    format!("ferricheck: resolved, {title} ({})", place(message))
  } else {
    format!(
      "ferricheck {}: {title} ({}). Reply {code} to acknowledge. {link}",
      message.severity.to_uppercase(),
      place(message),
    )
  }
}

/// What a page's call says before asking for a key.
#[must_use]
pub fn spoken(message: &Message) -> String {
  format!(
    "This is ferricheck. A {} incident in {}: {}. Press 1 to acknowledge.",
    message.severity,
    place(message),
    clipped(&message.title, 200),
  )
}

/// The page's row, made the first time this notification is sent and
/// counted against the organization's allowance then. None when the
/// allowance is used up.
async fn row_for(
  state: &AppState,
  page: &Page<'_>,
  number: &str,
) -> sqlx::Result<Option<(Uuid, String, Option<String>)>> {
  if let Some(row) = sqlx::query!(
    "SELECT id, ack_code, sid FROM phone_pages WHERE notification_id = $1",
    page.notification
  )
  .fetch_optional(&state.db)
  .await?
  {
    return Ok(Some((row.id, row.ack_code, row.sid)));
  }
  let limit = crate::api::data::effective_for(state, &state.db, page.org)
    .await?
    .max_phone_pages;
  let today = chrono::Utc::now().date_naive();
  let month = today.with_day(1).unwrap_or(today);
  let mut tx = state.db.begin().await?;
  let counted = sqlx::query_scalar!(
    "INSERT INTO phone_usage (org_id, month, pages) SELECT $1, $2, 1 WHERE $3 > 0
     ON CONFLICT (org_id, month) DO UPDATE SET pages = phone_usage.pages + 1 WHERE phone_usage.pages < $3
     RETURNING pages",
    page.org,
    month,
    i32::try_from(limit).unwrap_or(i32::MAX),
  )
  .fetch_optional(&mut *tx)
  .await?;
  if counted.is_none() {
    return Ok(None);
  }
  let code = format!("{:04}", rand::rng().random_range(0..10_000_u32));
  let id = sqlx::query_scalar!(
    "INSERT INTO phone_pages (notification_id, org_id, incident_id, user_id, kind, number, ack_code)
     VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    page.notification,
    page.org,
    page.incident,
    page.user,
    page.kind,
    number,
    code,
  )
  .fetch_one(&mut *tx)
  .await?;
  tx.commit().await?;
  Ok(Some((id, code, None)))
}

/// Texts or calls the person, as their verified number allows.
pub async fn page(state: &AppState, page: &Page<'_>, message: &Message) -> Outcome {
  Outcome::Sent(match send(state, page, message).await {
    Ok(Some(result)) => result,
    Ok(None) => return Outcome::OverAllowance,
    Err(error) => Err(failed(error.to_string())),
  })
}

async fn send(state: &AppState, page: &Page<'_>, message: &Message) -> sqlx::Result<Option<Result<Receipt, Failure>>> {
  let Some(twilio) = &state.twilio else {
    return Ok(Some(Ok(Receipt::skipped("this server does not page by phone"))));
  };
  if page.kind == "voice" && !pages(&message.event) {
    return Ok(Some(Ok(Receipt::skipped("a call is only made to page"))));
  }
  let phone = sqlx::query!(
    "SELECT number, opted_out_at FROM phone_numbers WHERE user_id = $1 AND verified_at IS NOT NULL",
    page.user
  )
  .fetch_optional(&state.db)
  .await?;
  let Some(phone) = phone else {
    return Ok(Some(Ok(Receipt::skipped("no verified phone number"))));
  };
  if page.kind == "sms" && phone.opted_out_at.is_some() {
    return Ok(Some(Ok(Receipt::skipped(
      "the number texted STOP; it is texted again once it texts START",
    ))));
  }
  let Some((id, code, sid)) = row_for(state, page, &phone.number).await? else {
    return Ok(None);
  };
  if let Some(sid) = sid {
    return Ok(Some(Ok(Receipt {
      excerpt: Some(format!("Twilio took it as {sid}")),
      ..Receipt::default()
    })));
  }
  let callback = state.config.link(&format!("/api/v1/twilio/pages/{id}/status"));
  let started = std::time::Instant::now();
  let sent = if page.kind == "voice" {
    let action = state.config.link(&format!("/api/v1/twilio/pages/{id}/voice"));
    twilio
      .call(
        &phone.number,
        &crate::phone::gather(&spoken(message), &action),
        &callback,
      )
      .await
  } else {
    twilio
      .text(&phone.number, &text_of(message, &code), Some(&callback))
      .await
  };
  let latency_ms = u32::try_from(started.elapsed().as_millis()).ok();
  match sent {
    Ok(sent) => {
      sqlx::query!(
        "UPDATE phone_pages SET sid = $2, status = $3, updated_at = now() WHERE id = $1",
        id,
        sent.sid,
        sent.status,
      )
      .execute(&state.db)
      .await?;
      Ok(Some(Ok(Receipt {
        status: Some(201),
        latency_ms,
        excerpt: Some(format!("Twilio {}: {}", sent.status, sent.sid)),
        ..Receipt::default()
      })))
    },
    Err(refused) => {
      sqlx::query!(
        "UPDATE phone_pages SET status = 'failed', error_code = $2, updated_at = now() WHERE id = $1",
        id,
        refused.code.map(|code| code.to_string()),
      )
      .execute(&state.db)
      .await?;
      if refused.code == Some(crate::phone::UNSUBSCRIBED) {
        opted_out(state, &phone.number, true).await?;
      }
      Ok(Some(Err(Failure {
        receipt: Receipt {
          status: refused.status,
          latency_ms,
          ..Receipt::default()
        },
        message: refused.to_string(),
        gone: refused.permanent,
        retry_after: refused.retry_after,
      })))
    },
  }
}

/// Records that `number` texted STOP (`out`) or START.
pub async fn opted_out(state: &AppState, number: &str, out: bool) -> sqlx::Result<()> {
  sqlx::query!(
    "UPDATE phone_numbers SET opted_out_at = CASE WHEN $2 THEN coalesce(opted_out_at, now()) END
     WHERE number = $1 AND verified_at IS NOT NULL",
    number,
    out,
  )
  .execute(&state.db)
  .await?;
  Ok(())
}
