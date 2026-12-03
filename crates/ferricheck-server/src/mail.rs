use std::time::Duration;

use anyhow::Context;
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use sqlx::Postgres;
use uuid::Uuid;

use crate::crypto::{Crypto, Purpose};
use crate::state::AppState;

#[derive(Clone)]
pub struct Mailer {
  transport: Option<AsyncSmtpTransport<Tokio1Executor>>,
  from: Mailbox,
}

impl std::fmt::Debug for Mailer {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Mailer(from {}, smtp {})", self.from, self.transport.is_some())
  }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Mail {
  pub to: String,
  pub subject: String,
  pub text: String,
  pub html: Option<String>,
}

impl Mailer {
  pub fn new(smtp_url: Option<&str>, from: &str) -> anyhow::Result<Self> {
    let transport = smtp_url
      .map(|url| {
        AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
          .map(lettre::transport::smtp::AsyncSmtpTransportBuilder::build)
      })
      .transpose()
      .context("FERRICHECK_SMTP_URL")?;
    if transport.is_none() {
      tracing::warn!("no FERRICHECK_SMTP_URL: no email is sent");
    }
    Ok(Self {
      transport,
      from: from.parse().context("FERRICHECK_MAIL_FROM")?,
    })
  }

  #[must_use]
  pub const fn configured(&self) -> bool {
    self.transport.is_some()
  }

  /// Refuses a server that would send no email without being told to:
  /// verification, invitations, password resets and email alerts would
  /// wait unsent with nobody the wiser.
  pub fn require(&self, email: crate::config::Email) -> anyhow::Result<()> {
    if self.configured() || email == crate::config::Email::Off {
      return Ok(());
    }
    anyhow::bail!(
      "FERRICHECK_SMTP_URL is not set, so no verification, invitation, password reset or alert email could be sent; \
       set it, or set FERRICHECK_EMAIL=off to run without email in development"
    )
  }

  pub async fn send(&self, mail: Mail) -> anyhow::Result<()> {
    self.deliver(mail, None).await
  }

  /// Sends mail to someone who subscribed to it, with the one-click
  /// unsubscribe headers (RFC 8058) that mailbox providers ask of bulk
  /// senders: `unsubscribe` takes a POST and ends the subscription.
  pub async fn send_subscribed(&self, mail: Mail, unsubscribe: &str) -> anyhow::Result<()> {
    self.deliver(mail, Some(unsubscribe)).await
  }

  async fn deliver(&self, mail: Mail, unsubscribe: Option<&str>) -> anyhow::Result<()> {
    let Some(transport) = &self.transport else {
      if let Some(url) = first_url(&mail.text) {
        tracing::info!(
          to = %mail.to,
          subject = %mail.subject,
          url,
          "email not sent: no SMTP server; action link logged"
        );
      } else {
        tracing::info!(to = %mail.to, subject = %mail.subject, "email not sent: no SMTP server");
      }
      anyhow::bail!("not sent: no SMTP server is configured");
    };
    let mut builder = Message::builder()
      .from(self.from.clone())
      .to(mail.to.parse()?)
      .subject(mail.subject);
    if let Some(url) = unsubscribe {
      builder = builder
        .raw_header(HeaderValue::new(
          HeaderName::new_from_ascii_str("List-Unsubscribe"),
          format!("<{url}>"),
        ))
        .raw_header(HeaderValue::new(
          HeaderName::new_from_ascii_str("List-Unsubscribe-Post"),
          "List-Unsubscribe=One-Click".to_owned(),
        ));
    }
    let message = match mail.html {
      Some(html) => builder.multipart(MultiPart::alternative_plain_html(mail.text, html))?,
      None => builder.body(mail.text)?,
    };
    transport.send(message).await?;
    Ok(())
  }
}

fn first_url(text: &str) -> Option<&str> {
  text
    .split_whitespace()
    .find(|word| word.starts_with("http://") || word.starts_with("https://"))
}

/// What a queued message is, which says how long it is worth sending.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
  /// Its link works for 48 hours.
  Verify,
  /// Its link works for as long as the invitation does.
  Invitation(Duration),
  /// Its link works for an hour.
  Reset,
  /// Last week's numbers, stale after a day.
  Digest,
  /// A usage threshold, a refusal or a failed payment: worth knowing for
  /// two days.
  Billing,
  /// Something changed about how the organization or the account is
  /// protected: worth knowing for two days.
  Security,
}

impl Kind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Verify => "verify",
      Self::Invitation(_) => "invitation",
      Self::Reset => "reset",
      Self::Digest => "digest",
      Self::Billing => "billing",
      Self::Security => "security",
    }
  }

  const fn lifetime(self) -> Duration {
    match self {
      Self::Verify | Self::Billing | Self::Security => Duration::from_hours(48),
      Self::Invitation(lifetime) => lifetime,
      Self::Reset => Duration::from_hours(1),
      Self::Digest => Duration::from_hours(24),
    }
  }
}

/// Queues `mail` in the caller's transaction, so it goes out only if that
/// commits and is retried until its link expires, whatever the SMTP server
/// does meanwhile.
pub async fn queue<'e, E>(executor: E, crypto: &Crypto, kind: Kind, mail: &Mail) -> anyhow::Result<()>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let sealed = crypto.seal_json(Purpose::Mail, mail)?;
  sqlx::query!(
    "INSERT INTO mail_outbox (kind, recipient, message, expires_at)
     VALUES ($1, $2, $3, now() + make_interval(secs => $4))",
    kind.as_str(),
    mail.to,
    sealed,
    kind.lifetime().as_secs_f64(),
  )
  .execute(executor)
  .await?;
  Ok(())
}

const BATCH: i64 = 20;

/// Sends queued mail. Every replica runs the loop; each claims its rows
/// with `FOR UPDATE SKIP LOCKED`.
pub async fn run_outbox(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(1));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    loop {
      match deliver_due(&state).await {
        Ok(count) if i64::try_from(count) == Ok(BATCH) => {},
        Ok(_) => break,
        Err(error) => {
          tracing::error!(error = %format!("{error:#}"), "the mail outbox failed");
          break;
        },
      }
    }
  }
}

struct Claimed {
  id: Uuid,
  kind: String,
  recipient: String,
  message: Option<Vec<u8>>,
  attempts: i32,
  expired: bool,
}

/// Sends the mail that is due, returning how many messages it claimed.
pub async fn deliver_due(state: &AppState) -> anyhow::Result<usize> {
  // Claiming pushes next_attempt_at out, which is the lease: a replica that
  // dies mid-send leaves the row to be retried after it.
  let claimed = sqlx::query_as!(
    Claimed,
    r#"UPDATE mail_outbox SET next_attempt_at = now() + interval '2 minutes', attempts = attempts + 1
       WHERE id IN (
         SELECT id FROM mail_outbox WHERE status = 'pending' AND next_attempt_at <= now()
         ORDER BY next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED
       )
       RETURNING id, kind, recipient, message, attempts, expires_at <= now() AS "expired!""#,
    BATCH,
  )
  .fetch_all(&state.db)
  .await?;
  let count = claimed.len();
  for row in claimed {
    let outcome = if row.expired {
      Err(anyhow::anyhow!("expired before it could be sent"))
    } else {
      match row
        .message
        .as_deref()
        .map(|sealed| state.crypto.open_json::<Mail>(Purpose::Mail, sealed))
      {
        Some(Ok(mail)) => state.mailer.send(mail).await,
        Some(Err(error)) => Err(error.context("opening the queued message")),
        None => Err(anyhow::anyhow!("the queued message is gone")),
      }
    };
    settle(state, &row, outcome).await?;
  }
  Ok(count)
}

async fn settle(state: &AppState, row: &Claimed, outcome: anyhow::Result<()>) -> sqlx::Result<()> {
  match outcome {
    Ok(()) => {
      sqlx::query!(
        "UPDATE mail_outbox SET status = 'sent', message = NULL, sent_at = now(), last_error = NULL WHERE id = $1",
        row.id
      )
      .execute(&state.db)
      .await?;
    },
    Err(error) => {
      let message: String = format!("{error:#}").chars().take(500).collect();
      // Doubling waits from 15 seconds, at most 10 minutes apart, until the
      // message's link would no longer work.
      let wait = 15_i32.saturating_mul(1 << (row.attempts - 1).clamp(0, 6)).min(600);
      let expired = sqlx::query_scalar!(
        r#"UPDATE mail_outbox
           SET last_error = $2,
               status = CASE WHEN now() + make_interval(secs => $3) >= expires_at THEN 'expired' ELSE 'pending' END,
               message = CASE WHEN now() + make_interval(secs => $3) >= expires_at THEN NULL ELSE message END,
               next_attempt_at = now() + make_interval(secs => $3)
           WHERE id = $1
           RETURNING status = 'expired' AS "expired!""#,
        row.id,
        message,
        f64::from(wait),
      )
      .fetch_one(&state.db)
      .await?;
      if expired {
        tracing::error!(
          kind = row.kind,
          to = row.recipient,
          error = message,
          "an email expired unsent"
        );
      } else {
        tracing::warn!(
          kind = row.kind,
          to = row.recipient,
          attempt = row.attempts,
          error = message,
          "an email could not be sent yet"
        );
      }
    },
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::first_url;

  #[test]
  fn first_url_extracts_action_links() {
    assert_eq!(
      first_url(
        "Confirm your email address by opening this link:\n\nhttp://localhost:3000/verify-email?token=fce_abc\n\nIt expires in 48 hours."
      ),
      Some("http://localhost:3000/verify-email?token=fce_abc")
    );
    assert_eq!(
      first_url("Reset here: https://app.example.com/reset-password?token=fce_xyz"),
      Some("https://app.example.com/reset-password?token=fce_xyz")
    );
    assert_eq!(first_url("No links in this message."), None);
  }
}
