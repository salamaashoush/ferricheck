//! A weekly email per organization: uptime, incidents, and the checks that
//! did worst. An organization is claimed by moving its `digest_sent_at`
//! forward before anything is sent, so replicas never send it twice.

use std::fmt::Write as _;
use std::time::Duration;

use uuid::Uuid;

use crate::mail::Mail;
use crate::state::AppState;

pub async fn run_digests(state: AppState) {
  let mut tick = tokio::time::interval(Duration::from_secs(3600));
  loop {
    tick.tick().await;
    if let Err(error) = send_due(&state).await {
      tracing::error!(error = %format!("{error:#}"), "weekly digest failed");
    }
  }
}

pub struct Digest {
  pub org_name: String,
  pub org_slug: String,
  pub checks: i64,
  pub runs: i64,
  pub failures: i64,
  pub incidents: i64,
  pub open_incidents: i64,
  pub mean_minutes_to_resolve: Option<f64>,
  /// Name and uptime percentage, worst first.
  pub worst: Vec<(String, f64)>,
}

/// Mails each member who has not opted out of an organization a week past
/// its last digest (or creation). Each organization is claimed and its mail
/// queued in one transaction, so one that fails is due again next time
/// and the others go out regardless.
pub async fn send_due(state: &AppState) -> anyhow::Result<usize> {
  let due = sqlx::query_scalar!(
    "SELECT id FROM organizations
     WHERE coalesce(digest_sent_at, created_at) < now() - interval '7 days'
     ORDER BY coalesce(digest_sent_at, created_at)
     LIMIT 50"
  )
  .fetch_all(&state.db)
  .await?;
  let mut sent = 0;
  for org in due {
    match send(state, org).await {
      Ok(count) => sent += count,
      Err(error) => tracing::error!(%org, error = %format!("{error:#}"), "an organization's weekly digest failed"),
    }
  }
  Ok(sent)
}

async fn send(state: &AppState, org: Uuid) -> anyhow::Result<usize> {
  let mut tx = state.db.begin().await?;
  let claimed = sqlx::query_scalar!(
    r#"UPDATE organizations SET digest_sent_at = now()
       WHERE id = (
         SELECT id FROM organizations
         WHERE id = $1 AND coalesce(digest_sent_at, created_at) < now() - interval '7 days'
         FOR UPDATE SKIP LOCKED
       )
       RETURNING id"#,
    org
  )
  .fetch_optional(&mut *tx)
  .await?;
  if claimed.is_none() {
    return Ok(0);
  }
  let Some(digest) = build(state, org).await? else {
    tx.commit().await?;
    return Ok(0);
  };
  let recipients = sqlx::query_scalar!(
    r#"SELECT u.email::text AS "email!" FROM memberships m JOIN users u ON u.id = m.user_id
       WHERE m.org_id = $1 AND u.weekly_digest AND u.email_verified_at IS NOT NULL"#,
    org
  )
  .fetch_all(&mut *tx)
  .await?;
  let text = render(
    &digest,
    &state.config.link(&format!("/{}", digest.org_slug)),
    &state.config.link("/account"),
  );
  for to in &recipients {
    let mail = Mail {
      to: to.clone(),
      subject: format!("{}: your week in ferricheck", digest.org_name),
      text: text.clone(),
      html: None,
    };
    crate::mail::queue(&mut *tx, &state.crypto, crate::mail::Kind::Digest, &mail).await?;
  }
  tx.commit().await?;
  Ok(recipients.len())
}

/// The week in numbers, or `None` for an organization with no checks.
pub async fn build(state: &AppState, org: Uuid) -> anyhow::Result<Option<Digest>> {
  let row = sqlx::query!(
    r#"SELECT o.name, o.slug,
              (SELECT count(*) FROM checks c WHERE c.org_id = o.id) AS "checks!",
              (SELECT count(*) FROM incidents i WHERE i.org_id = o.id AND i.opened_at > now() - interval '7 days') AS "incidents!",
              (SELECT count(*) FROM incidents i WHERE i.org_id = o.id AND i.status <> 'resolved') AS "open!",
              (SELECT avg(extract(epoch FROM i.resolved_at - i.opened_at) / 60)::float8 FROM incidents i
                WHERE i.org_id = o.id AND i.resolved_at > now() - interval '7 days') AS mttr
       FROM organizations o WHERE o.id = $1"#,
    org
  )
  .fetch_one(&state.db)
  .await?;
  if row.checks == 0 {
    return Ok(None);
  }
  let per_check = sqlx::query!(
    r#"SELECT c.name, sum(h.runs)::bigint AS "runs!", sum(h.failures)::bigint AS "failures!"
       FROM check_stats_hourly h JOIN checks c ON c.id = h.check_id
       WHERE c.org_id = $1 AND h.hour >= now() - interval '7 days'
       GROUP BY c.id, c.name"#,
    org
  )
  .fetch_all(&state.db)
  .await?;
  let ratio = |runs: i64, failures: i64| -> f64 {
    let runs = u32::try_from(runs).unwrap_or(u32::MAX).max(1);
    let failures = u32::try_from(failures).unwrap_or(u32::MAX).min(runs);
    100.0 * f64::from(runs - failures) / f64::from(runs)
  };
  let mut worst: Vec<(String, f64)> = per_check
    .iter()
    .filter(|c| c.failures > 0)
    .map(|c| (c.name.clone(), ratio(c.runs, c.failures)))
    .collect();
  worst.sort_by(|a, b| a.1.total_cmp(&b.1));
  worst.truncate(5);
  Ok(Some(Digest {
    org_name: row.name,
    org_slug: row.slug,
    checks: row.checks,
    runs: per_check.iter().map(|c| c.runs).sum(),
    failures: per_check.iter().map(|c| c.failures).sum(),
    incidents: row.incidents,
    open_incidents: row.open,
    mean_minutes_to_resolve: row.mttr,
    worst,
  }))
}

fn count(n: i64, noun: &str) -> String {
  if n == 1 {
    format!("1 {noun}")
  } else {
    format!("{n} {noun}s")
  }
}

#[must_use]
pub fn render(digest: &Digest, dashboard: &str, account: &str) -> String {
  let uptime = if digest.runs == 0 {
    "no runs".to_owned()
  } else {
    let runs = u32::try_from(digest.runs).unwrap_or(u32::MAX);
    let failures = u32::try_from(digest.failures).unwrap_or(u32::MAX).min(runs);
    format!("{:.2}% uptime", 100.0 * f64::from(runs - failures) / f64::from(runs))
  };
  let mut text = format!(
    "{}, the last seven days\n\n{} ran {}: {uptime}.\n{} opened",
    digest.org_name,
    count(digest.checks, "check"),
    count(digest.runs, "time"),
    count(digest.incidents, "incident")
  );
  if let Some(minutes) = digest.mean_minutes_to_resolve {
    let _ = write!(text, ", resolved in {minutes:.0} minutes on average");
  }
  text.push('.');
  if digest.open_incidents > 0 {
    let verb = if digest.open_incidents == 1 { "is" } else { "are" };
    let _ = write!(
      text,
      "\n{} {verb} still open.",
      count(digest.open_incidents, "incident")
    );
  }
  if !digest.worst.is_empty() {
    text.push_str("\n\nLeast reliable:\n");
    for (name, uptime) in &digest.worst {
      let _ = writeln!(text, "  {uptime:6.2}%  {name}");
    }
  }
  let _ = write!(
    text,
    "\nOpen the dashboard: {dashboard}\n\nStop these emails from your account page: {account}"
  );
  text
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn renders_the_week() {
    let digest = Digest {
      org_name: "Acme".into(),
      org_slug: "acme".into(),
      checks: 3,
      runs: 2000,
      failures: 20,
      incidents: 2,
      open_incidents: 1,
      mean_minutes_to_resolve: Some(12.4),
      worst: vec![("Checkout".into(), 97.5)],
    };
    let text = render(
      &digest,
      "https://ferricheck.example.com/acme",
      "https://ferricheck.example.com/account",
    );
    assert!(text.contains("3 checks ran 2000 times: 99.00% uptime."), "{text}");
    assert!(
      text.contains("2 incidents opened, resolved in 12 minutes on average."),
      "{text}"
    );
    assert!(text.contains("1 incident is still open."), "{text}");
    assert!(text.ends_with("https://ferricheck.example.com/account"));
    assert!(text.contains(" 97.50%  Checkout"));
  }
}
