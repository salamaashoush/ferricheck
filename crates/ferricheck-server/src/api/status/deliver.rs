//! Sends what status page subscribers are owed: confirmations and report
//! updates, by email or signed webhook. Every replica runs the loop; each
//! claims its rows with `FOR UPDATE SKIP LOCKED`.

use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::crypto::Purpose;
use crate::mail::Mail;
use crate::state::AppState;

const BATCH: i64 = 50;
/// Ten tries with doubling waits from one minute, capped at two hours:
/// about eight and a half hours before a delivery gives up.
const MAX_ATTEMPTS: i16 = 10;

pub async fn run_deliveries(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(2));
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    tick.tick().await;
    loop {
      match deliver_due(&state).await {
        Ok(count) if i64::try_from(count) == Ok(BATCH) => {},
        Ok(_) => break,
        Err(error) => {
          tracing::error!(%error, "status page deliveries failed");
          break;
        },
      }
    }
  }
}

struct Claimed {
  id: Uuid,
  kind: String,
  attempts: i16,
  subscriber: Uuid,
  update: Option<Uuid>,
  report: Option<Uuid>,
}

/// Sends the deliveries that are due, returning how many it claimed.
pub async fn deliver_due(state: &AppState) -> anyhow::Result<usize> {
  // Claiming pushes next_attempt_at out, which is the lease: a replica that
  // dies mid-send leaves the row to be retried after it.
  let claimed = sqlx::query_as!(
    Claimed,
    r#"UPDATE status_deliveries SET next_attempt_at = now() + interval '2 minutes', attempts = attempts + 1
       WHERE id IN (
         SELECT id FROM status_deliveries WHERE status = 'pending' AND next_attempt_at <= now()
         ORDER BY next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED
       )
       RETURNING id, kind, attempts, subscriber_id AS subscriber, update_id AS update, report_id AS report"#,
    BATCH,
  )
  .fetch_all(&state.db)
  .await?;
  let count = claimed.len();
  for delivery in claimed {
    let outcome = send(state, &delivery).await;
    settle(state, &delivery, outcome).await?;
  }
  Ok(count)
}

async fn settle(state: &AppState, delivery: &Claimed, outcome: anyhow::Result<()>) -> sqlx::Result<()> {
  match outcome {
    Ok(()) => {
      sqlx::query!(
        "UPDATE status_deliveries SET status = 'sent', sent_at = now(), last_error = NULL WHERE id = $1",
        delivery.id
      )
      .execute(&state.db)
      .await?;
      sqlx::query!(
        r#"UPDATE status_subscribers SET failures = 0,
                  confirmed_at = CASE WHEN kind = 'webhook' AND $2 THEN coalesce(confirmed_at, now())
                                      ELSE confirmed_at END
           WHERE id = $1"#,
        delivery.subscriber,
        delivery.kind == "confirm",
      )
      .execute(&state.db)
      .await?;
    },
    Err(error) => {
      let message: String = format!("{error:#}").chars().take(500).collect();
      if delivery.attempts >= MAX_ATTEMPTS {
        sqlx::query!(
          "UPDATE status_deliveries SET status = 'failed', last_error = $2 WHERE id = $1",
          delivery.id,
          message,
        )
        .execute(&state.db)
        .await?;
        sqlx::query!(
          r#"UPDATE status_subscribers SET failures = failures + 1,
                    disabled_at = CASE WHEN kind = 'webhook' THEN coalesce(disabled_at, now()) END
             WHERE id = $1"#,
          delivery.subscriber,
        )
        .execute(&state.db)
        .await?;
      } else {
        let wait = 60_i32
          .saturating_mul(1 << (delivery.attempts - 1).clamp(0, 7))
          .min(7200);
        sqlx::query!(
          r#"UPDATE status_deliveries SET last_error = $2, next_attempt_at = now() + make_interval(secs => $3)
             WHERE id = $1"#,
          delivery.id,
          message,
          f64::from(wait),
        )
        .execute(&state.db)
        .await?;
      }
    },
  }
  Ok(())
}

struct Target {
  email: Option<String>,
  url: Option<String>,
  secret: Option<String>,
  token: String,
  page_id: Uuid,
  page_title: String,
  page_slug: String,
  page_domain: Option<String>,
}

impl Target {
  /// Where readers find `path` of the page.
  fn link(&self, state: &AppState, path: &str) -> String {
    super::link(state, &self.page_slug, self.page_domain.as_deref(), path)
  }
}

async fn target(state: &AppState, subscriber: Uuid) -> anyhow::Result<Option<Target>> {
  let Some(row) = sqlx::query!(
    r#"SELECT s.email, s.webhook_url, s.webhook_secret, s.token_sealed, s.disabled_at,
              p.id AS page_id, p.org_id, p.title, p.slug, p.published,
              CASE WHEN p.domain_verified_at IS NOT NULL THEN p.custom_domain END AS page_domain
       FROM status_subscribers s JOIN status_pages p ON p.id = s.page_id WHERE s.id = $1"#,
    subscriber
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(None);
  };
  if row.disabled_at.is_some() || !row.published {
    return Ok(None);
  }
  let open = |purpose: Purpose, sealed: Option<Vec<u8>>| async move {
    match sealed {
      Some(bytes) => Ok::<_, anyhow::Error>(Some(String::from_utf8(
        state.keys.open(row.org_id, purpose, &bytes).await?,
      )?)),
      None => Ok(None),
    }
  };
  Ok(Some(Target {
    email: row.email,
    url: open(Purpose::StatusWebhookUrl, row.webhook_url).await?,
    secret: open(Purpose::StatusWebhookSecret, row.webhook_secret).await?,
    token: String::from_utf8(
      state
        .keys
        .open(row.org_id, Purpose::StatusSubscriberToken, &row.token_sealed)
        .await?,
    )?,
    page_id: row.page_id,
    page_title: row.title,
    page_slug: row.slug,
    page_domain: row.page_domain,
  }))
}

/// The links every message carries: the manage page, the one-click
/// unsubscribe, and the page.
struct Links {
  manage: String,
  unsubscribe: String,
  page: String,
}

async fn send(state: &AppState, delivery: &Claimed) -> anyhow::Result<()> {
  // A subscriber who left, or a page no longer published, is owed nothing.
  let Some(target) = target(state, delivery.subscriber).await? else {
    return Ok(());
  };
  let links = Links {
    manage: target.link(state, &format!("/subscription?token={}", target.token)),
    unsubscribe: state
      .config
      .link(&format!("/api/v1/public/subscriptions/{}/unsubscribe", target.token)),
    page: target.link(state, ""),
  };
  match (delivery.kind.as_str(), delivery.update, delivery.report) {
    ("confirm", _, _) => confirm(state, &target, &links, delivery.id).await,
    ("update", Some(update), _) => update_message(state, &target, &links, delivery.id, update).await,
    ("postmortem", _, Some(report)) => postmortem(state, &target, &links, delivery.id, report).await,
    _ => Ok(()),
  }
}

async fn confirm(state: &AppState, target: &Target, links: &Links, id: Uuid) -> anyhow::Result<()> {
  if let Some(email) = &target.email {
    return state
      .mailer
      .send(Mail {
        to: email.clone(),
        subject: format!("Confirm your subscription to {}", target.page_title),
        text: format!(
          "Someone, hopefully you, asked to hear about {title} at {page}.\n\n\
           Confirm to get an email when they post about an outage or maintenance:\n{manage}\n\n\
           If it was not you, ignore this email and nothing more is sent.\n",
          title = target.page_title,
          page = links.page,
          manage = links.manage,
        ),
        html: None,
      })
      .await;
  }
  let body = json!({
    "meta": { "unsubscribe": links.unsubscribe, "type": "subscription.confirmation" },
    "page": { "id": target.page_id, "name": target.page_title, "url": links.page },
  });
  post(state, target, id, &body).await
}

async fn update_message(
  state: &AppState,
  target: &Target,
  links: &Links,
  id: Uuid,
  update: Uuid,
) -> anyhow::Result<()> {
  let Some(report) = report_of(state, update).await? else {
    return Ok(());
  };
  let link = target.link(state, &format!("/incidents/{}", report.id));
  if let Some(email) = &target.email {
    let affected = if report.components.is_empty() {
      String::new()
    } else {
      format!("Affects {}.\n\n", report.components.join(", "))
    };
    return state
      .mailer
      .send_subscribed(
        Mail {
          to: email.clone(),
          subject: format!("[{}] {}: {}", target.page_title, report.title, report.state_label),
          text: format!(
            "{state}: {message}\n\n{affected}Follow it at {link}\n\n\
             You get this because you subscribed to {title}. Choose what you hear about or \
             unsubscribe: {manage}\n",
            state = report.state_label,
            message = report.message,
            title = target.page_title,
            manage = links.manage,
          ),
          html: None,
        },
        &links.unsubscribe,
      )
      .await;
  }
  let body = json!({
    "meta": { "unsubscribe": links.unsubscribe, "type": "report.updated" },
    "page": { "id": target.page_id, "name": target.page_title, "url": links.page },
    "incident": {
      "id": report.id,
      "name": report.title,
      "kind": report.kind,
      "status": report.state,
      "shortlink": link,
      "components": report.impacts,
      "incident_updates": [{ "status": report.state, "body": report.message, "created_at": report.created_at }],
    },
  });
  post(state, target, id, &body).await
}

async fn postmortem(state: &AppState, target: &Target, links: &Links, id: Uuid, report: Uuid) -> anyhow::Result<()> {
  let Some(row) = sqlx::query!(
    "SELECT title, postmortem FROM status_reports WHERE id = $1 AND postmortem_at IS NOT NULL",
    report
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(());
  };
  let link = target.link(state, &format!("/incidents/{report}"));
  if let Some(email) = &target.email {
    return state
      .mailer
      .send_subscribed(
        Mail {
          to: email.clone(),
          subject: format!("[{}] What we learned: {}", target.page_title, row.title),
          text: format!(
            "{postmortem}\n\nRead it with the incident at {link}\n\n\
             You get this because you subscribed to {title}. Choose what you hear about or \
             unsubscribe: {manage}\n",
            postmortem = row.postmortem,
            title = target.page_title,
            manage = links.manage,
          ),
          html: None,
        },
        &links.unsubscribe,
      )
      .await;
  }
  let body = json!({
    "meta": { "unsubscribe": links.unsubscribe, "type": "report.postmortem" },
    "page": { "id": target.page_id, "name": target.page_title, "url": links.page },
    "incident": { "id": report, "name": row.title, "shortlink": link, "postmortem_body": row.postmortem },
  });
  post(state, target, id, &body).await
}

struct UpdateOf {
  id: Uuid,
  title: String,
  kind: String,
  state: String,
  state_label: String,
  message: String,
  components: Vec<String>,
  impacts: Value,
  created_at: chrono::DateTime<chrono::Utc>,
}

async fn report_of(state: &AppState, update: Uuid) -> anyhow::Result<Option<UpdateOf>> {
  let Some(row) = sqlx::query!(
    r#"SELECT r.id, r.title, r.kind, u.state, u.message, u.impacts, u.created_at
       FROM status_report_updates u JOIN status_reports r ON r.id = u.report_id
       WHERE u.id = $1 AND NOT r.draft"#,
    update
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(None);
  };
  let components = row
    .impacts
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|impact| impact["name"].as_str().map(str::to_owned))
    .collect();
  let mut label = row.state.replace('_', " ");
  if let Some(first) = label.get_mut(0..1) {
    first.make_ascii_uppercase();
  }
  Ok(Some(UpdateOf {
    id: row.id,
    title: row.title,
    kind: row.kind,
    state: row.state,
    state_label: label,
    message: row.message,
    components,
    impacts: row.impacts,
    created_at: row.created_at,
  }))
}

/// Posts `body` to a webhook subscriber through the egress client, signed
/// with Standard Webhooks headers under its own secret.
async fn post(state: &AppState, target: &Target, id: Uuid, body: &Value) -> anyhow::Result<()> {
  let (Some(url), Some(secret)) = (&target.url, &target.secret) else {
    anyhow::bail!("the subscriber has no webhook");
  };
  let bytes = serde_json::to_vec(body)?;
  let timestamp = chrono::Utc::now().timestamp();
  let message = format!("msg_{}", id.simple());
  let response = state
    .egress
    .post(url)
    .header("content-type", "application/json")
    .header("webhook-id", &message)
    .header("webhook-timestamp", timestamp.to_string())
    .header(
      "webhook-signature",
      crate::notify::deliver::standard_signature(&[secret.as_str()], &message, timestamp, &bytes),
    )
    .timeout(Duration::from_secs(10))
    .body(bytes)
    .send()
    .await?;
  if response.status().is_success() {
    Ok(())
  } else {
    anyhow::bail!("answered {}", response.status())
  }
}
