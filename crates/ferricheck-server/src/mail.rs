use anyhow::Context;
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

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

#[derive(Debug, Clone)]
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
      tracing::warn!("no FERRICHECK_SMTP_URL: emails are written to the log instead of sent");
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
      tracing::info!(to = %mail.to, subject = %mail.subject, body = %mail.text, "email (not sent: no SMTP)");
      return Ok(());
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
