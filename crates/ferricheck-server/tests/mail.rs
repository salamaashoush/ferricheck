#![cfg(test)]
//! Email that is not an alert waits out an SMTP server that is down rather
//! than being lost with the request that asked for it.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use common::TestApp;
use serde_json::json;
use sqlx::PgPool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// The SMTP a mail transport speaks, enough of it to take messages, keeping
/// each message's data.
struct Sink {
  received: Arc<Mutex<Vec<String>>>,
}

impl Sink {
  async fn listen(port: u16) -> Self {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let kept = received.clone();
    tokio::spawn(async move {
      while let Ok((socket, _)) = listener.accept().await {
        let kept = kept.clone();
        tokio::spawn(async move {
          let (read, mut write) = socket.into_split();
          let mut lines = BufReader::new(read).lines();
          write.write_all(b"220 sink ESMTP\r\n").await.unwrap();
          let mut data: Option<String> = None;
          while let Ok(Some(line)) = lines.next_line().await {
            if let Some(body) = data.as_mut() {
              if line == "." {
                // Quoted-printable, as the transport sends text: soft line
                // breaks joined, `=3D` back to `=`.
                let body = data.take().unwrap().replace("=\n", "").replace("=3D", "=");
                kept.lock().unwrap().push(body);
                write.write_all(b"250 queued\r\n").await.unwrap();
              } else {
                body.push_str(&line);
                body.push('\n');
              }
              continue;
            }
            let verb = line.split_whitespace().next().unwrap_or_default().to_uppercase();
            let reply: &[u8] = match verb.as_str() {
              "EHLO" | "HELO" => b"250 sink\r\n",
              "DATA" => {
                data = Some(String::new());
                b"354 go ahead\r\n"
              },
              "QUIT" => {
                let _ = write.write_all(b"221 bye\r\n").await;
                break;
              },
              _ => b"250 ok\r\n",
            };
            write.write_all(reply).await.unwrap();
          }
        });
      }
    });
    Self { received }
  }

  fn messages(&self) -> Vec<String> {
    self.received.lock().unwrap().clone()
  }
}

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
  let sink = Sink::listen(port).await;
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
      axum::http::Method::POST,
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

  let sink = Sink::listen(port).await;
  assert_eq!(ferricheck_server::mail::deliver_due(&app.state).await.unwrap(), 1);
  assert_eq!(sink.messages(), Vec::<String>::new());
  assert_eq!(
    statuses(&pool).await,
    [("verify".to_owned(), "expired".to_owned(), false)]
  );
}
