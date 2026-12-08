#![cfg(test)]
//! Email that is not an alert waits out an SMTP server that is down rather
//! than being lost with the request that asked for it.

mod common;

use axum::http::StatusCode;
use common::{MailSink, TestApp};
use ferricheck_server::config::Email;
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;

/// A port nothing listens on, as an SMTP server that is down looks.
async fn closed_port() -> u16 {
  TcpListener::bind("127.0.0.1:0")
    .await
    .unwrap()
    .local_addr()
    .unwrap()
    .port()
}

async fn statuses(pool: &PgPool) -> Vec<(String, String, bool)> {
  sqlx::query!(r#"SELECT kind, status, message IS NOT NULL AS "sealed!" FROM mail_outbox ORDER BY created_at, id"#)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.kind, row.status, row.sealed))
    .collect()
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mail_waits_out_an_smtp_outage(pool: PgPool) {
  let port = closed_port().await;
  let app = TestApp::with(pool.clone(), |config| {
    config.smtp_url = Some(format!("smtp://127.0.0.1:{port}"));
  });

  // Sign-up and an invitation go through while the SMTP server is down.
  let (cookie, org) = app.signup("salama@example.com", "Acme").await;
  sqlx::query("UPDATE users SET email_verified_at = now() WHERE email = 'salama@example.com'")
    .execute(&pool)
    .await
    .unwrap();
  let invited = app
    .post(
      &format!("/api/v1/orgs/{org}/invitations"),
      &cookie,
      json!({ "email": "invitee@example.com", "role": "member" }),
    )
    .await;
  assert_eq!(invited.status, StatusCode::CREATED, "{}", invited.body);

  assert_eq!(ferricheck_server::mail::deliver_due(&app.state).await.unwrap(), 2);
  assert_eq!(
    statuses(&pool).await,
    [
      ("verify".to_owned(), "pending".to_owned(), true),
      ("invitation".to_owned(), "pending".to_owned(), true)
    ]
  );
  let waiting = sqlx::query!("SELECT attempts, last_error, next_attempt_at > now() AS later FROM mail_outbox")
    .fetch_all(&pool)
    .await
    .unwrap();
  assert!(
    waiting
      .iter()
      .all(|row| row.attempts == 1 && row.last_error.is_some() && row.later == Some(true)),
    "{waiting:?}"
  );
  // The link in a waiting message is a credential, so it is never stored
  // in the clear.
  let stored = sqlx::query_scalar!(r#"SELECT message AS "message!" FROM mail_outbox"#)
    .fetch_all(&pool)
    .await
    .unwrap();
  assert!(
    stored
      .iter()
      .all(|bytes| !String::from_utf8_lossy(bytes).contains("token="))
  );

  // The server comes back; the next attempts deliver both.
  let sink = MailSink::listen(port).await;
  sqlx::query!("UPDATE mail_outbox SET next_attempt_at = now()")
    .execute(&pool)
    .await
    .unwrap();
  assert_eq!(ferricheck_server::mail::deliver_due(&app.state).await.unwrap(), 2);
  // Both were due at once, so they may go out in either order.
  let messages = sink.messages();
  assert_eq!(messages.len(), 2, "{messages:?}");
  let to = |address: &str| {
    messages
      .iter()
      .find(|message| message.contains(&format!("To: {address}")))
      .unwrap_or_else(|| panic!("nothing for {address}: {messages:?}"))
  };
  assert!(to("salama@example.com").contains("/verify-email?token=fce_"));
  assert!(to("invitee@example.com").contains("/invite?token=fci_"));
  assert_eq!(
    statuses(&pool).await,
    [
      ("verify".to_owned(), "sent".to_owned(), false),
      ("invitation".to_owned(), "sent".to_owned(), false)
    ]
  );
  assert_eq!(ferricheck_server::mail::deliver_due(&app.state).await.unwrap(), 0);
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mail_whose_link_expired_is_dropped_unsent(pool: PgPool) {
  let port = closed_port().await;
  let app = TestApp::with(pool.clone(), |config| {
    config.smtp_url = Some(format!("smtp://127.0.0.1:{port}"));
  });
  let signed_up = app
    .request(
      http::Method::POST,
      "/api/v1/auth/signup",
      None,
      Some(json!({ "name": "Salama", "email": "salama@example.com", "password": "correct horse battery" })),
    )
    .await;
  assert_eq!(signed_up.status, StatusCode::CREATED, "{}", signed_up.body);
  sqlx::query!("UPDATE mail_outbox SET expires_at = now() - interval '1 second'")
    .execute(&pool)
    .await
    .unwrap();

  let sink = MailSink::listen(port).await;
  assert_eq!(ferricheck_server::mail::deliver_due(&app.state).await.unwrap(), 1);
  assert_eq!(sink.messages(), Vec::<String>::new());
  assert_eq!(
    statuses(&pool).await,
    [("verify".to_owned(), "expired".to_owned(), false)]
  );
}

#[sqlx::test(migrator = "ferricheck_server::MIGRATOR")]
async fn mail_with_no_smtp_server_stays_unsent(pool: PgPool) {
  let app = TestApp::new(pool.clone());
  assert!(
    app.state.mailer.require(Email::Required).is_err(),
    "serving with no SMTP server needs saying so"
  );
  assert!(app.state.mailer.require(Email::Off).is_ok());
  app.signup("salama@example.com", "Acme").await;

  assert_eq!(ferricheck_server::mail::deliver_due(&app.state).await.unwrap(), 1);
  assert_eq!(
    statuses(&pool).await,
    [("verify".to_owned(), "pending".to_owned(), true)],
    "nothing went out, so nothing is marked sent"
  );
  let error = sqlx::query_scalar!("SELECT last_error FROM mail_outbox")
    .fetch_one(&pool)
    .await
    .unwrap();
  assert!(error.is_some_and(|error| error.contains("no SMTP server")));
}
