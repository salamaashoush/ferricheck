//! The billable meter: browser time on public locations, in seconds, read
//! from `usage_hourly`. For a paying organization it is what was reported
//! to Stripe for the period plus what waits for the hour to close, so the
//! figure on the billing page is the one the invoice will carry. A trial's
//! usage is never reported, and its meter reads the rollup directly.
//!
//! The meter also decides when browser work on public locations is
//! refused: a plan without a price has a hard monthly allowance, a trial
//! has its plan's included minutes, and a paid plan has the spend limit its
//! owners set, if any. The agent's model cost is held the same way against
//! the plan's credit: past it, a paid plan whose subscription carries the
//! agent's price carries on and is billed for the rest, up to the same
//! spend limit; every other plan, and a trial, stops until the next period. The decision is stored on the organization as the
//! time the refusal ends, so the paths that queue work read one column and
//! the next period lifts it without anything running.

use chrono::{DateTime, Datelike, TimeZone, Utc};
use serde_json::json;
use uuid::Uuid;

use super::catalogue::{PlanPrice, Rate};
use crate::cloud::plans::Plan;
use crate::error::{ApiError, ApiResult};
use crate::events::{self, EventKind};
use crate::mail::{self, Mail};
use crate::state::AppState;

/// Why browser work on public locations is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
  /// The plan's monthly browser minutes are used up.
  Allowance,
  /// The trial's included browser minutes are used up.
  TrialAllowance,
  /// Usage beyond the included minutes reached the spend limit.
  SpendLimit,
}

impl BlockReason {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Allowance => "allowance",
      Self::TrialAllowance => "trial_allowance",
      Self::SpendLimit => "spend_limit",
    }
  }

  fn parse(text: &str) -> Option<Self> {
    [Self::Allowance, Self::TrialAllowance, Self::SpendLimit]
      .into_iter()
      .find(|reason| reason.as_str() == text)
  }

  const fn code(self) -> &'static str {
    match self {
      Self::Allowance | Self::TrialAllowance => "browser_allowance_reached",
      Self::SpendLimit => "spend_limit_reached",
    }
  }
}

/// Why the agent may not spend on ferricheck's key now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStop {
  /// The period's credit is spent and nothing past it is billed.
  Credit,
  /// What the period costs past the plan reached the spend limit.
  SpendLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
  pub reason: BlockReason,
  pub until: DateTime<Utc>,
}

/// Where an organization stands with billing right now.
#[derive(Debug, Clone)]
pub struct Standing {
  pub slug: String,
  pub name: String,
  pub plan: Plan,
  /// An operator assigned the plan; Stripe has no say and nothing is
  /// metered.
  pub assigned: bool,
  /// A Stripe subscription pays for the plan.
  pub subscribed: bool,
  pub has_customer: bool,
  pub status: Option<String>,
  pub trial_end: Option<DateTime<Utc>>,
  pub cancel_at: Option<DateTime<Utc>>,
  pub past_due_since: Option<DateTime<Utc>>,
  /// The billing period: the subscription's, or the calendar month in UTC
  /// for a plan without one.
  pub period_start: DateTime<Utc>,
  pub period_end: DateTime<Utc>,
  /// Browser seconds on public locations this period.
  pub used_seconds: i64,
  /// What the plan includes a period; none when the organization is not
  /// metered.
  pub included_seconds: Option<i64>,
  /// The plan's prices, for a plan Stripe sells.
  pub price: Option<PlanPrice>,
  pub spend_limit: Option<i64>,
  /// What is stored and still holds.
  pub blocked: Option<Block>,
  pub agent: AgentUse,
}

/// The agent's model cost this period against the plan's credit.
#[derive(Debug, Clone)]
pub struct AgentUse {
  /// The plan's credit a period.
  pub credit_cents: u32,
  /// The cost on ferricheck's key, in millionths of a dollar.
  pub spent_micros: i64,
  /// The part of it past the credit that is billed.
  pub overage_micros: i64,
  /// The subscription carries the agent's usage price.
  pub metered: bool,
  /// The agent's price per cent of model cost, when Stripe sells it.
  pub rate: Option<Rate>,
}

impl Standing {
  #[must_use]
  pub fn trialing(&self) -> bool {
    self.subscribed && self.status.as_deref() == Some("trialing")
  }

  /// What usage beyond the included minutes costs so far, in minor units.
  /// A trial's usage is not billed.
  #[must_use]
  pub fn overage_minor(&self) -> i64 {
    match &self.price {
      Some(price) if self.subscribed && !self.trialing() => price.overage_minor(self.used_seconds),
      _ => 0,
    }
  }

  /// The agent carries on past its credit, and the cost beyond is billed.
  #[must_use]
  pub fn agent_billed(&self) -> bool {
    self.subscribed && !self.trialing() && self.agent.metered && self.agent.rate.is_some()
  }

  /// What the agent's cost past its credit costs so far, in minor units.
  #[must_use]
  pub fn agent_overage_minor(&self) -> i64 {
    match self.agent.rate {
      Some(rate) if self.subscribed && !self.trialing() => rate.cost_of_micros(self.agent.overage_micros),
      _ => 0,
    }
  }

  fn spend_limit_reached(&self) -> bool {
    self
      .spend_limit
      .is_some_and(|limit| self.overage_minor() + self.agent_overage_minor() >= limit)
  }

  /// Whether the agent must stop spending on ferricheck's key, and why.
  #[must_use]
  pub fn agent_stop(&self) -> Option<AgentStop> {
    if self.agent.spent_micros < i64::from(self.agent.credit_cents) * 10_000 {
      None
    } else if !self.agent_billed() {
      Some(AgentStop::Credit)
    } else {
      self.spend_limit_reached().then_some(AgentStop::SpendLimit)
    }
  }

  /// Whether browser work on public locations should be refused, and
  /// until when.
  #[must_use]
  pub fn due_block(&self) -> Option<Block> {
    let included = self.included_seconds?;
    let spent = self.used_seconds >= included;
    let reason = if !self.subscribed {
      spent.then_some(BlockReason::Allowance)
    } else if self.trialing() {
      spent.then_some(BlockReason::TrialAllowance)
    } else {
      (spent && self.spend_limit_reached()).then_some(BlockReason::SpendLimit)
    }?;
    Some(Block {
      reason,
      until: self.period_end,
    })
  }
}

fn month_of(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
  let first = |year: i32, month: u32| Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0).single().unwrap_or(now);
  let start = first(now.year(), now.month());
  let end = if now.month() == 12 {
    first(now.year() + 1, 1)
  } else {
    first(now.year(), now.month() + 1)
  };
  (start, end)
}

/// The organization's standing, or none when there is no such
/// organization.
#[allow(
  clippy::too_many_lines,
  reason = "assembles the organization's complete billing standing in one place"
)]
pub async fn standing(state: &AppState, org: Uuid) -> anyhow::Result<Option<Standing>> {
  let Some(row) = sqlx::query!(
    r#"SELECT o.slug, o.name,
              coalesce(b.plan, 'free') AS "plan!",
              b.assigned_plan, b.billing_plan, b.stripe_customer_id, b.billing_status, b.billing_trial_end,
              b.billing_cancel_at, b.billing_past_due_since, b.billing_period_start, b.billing_period_end,
              b.billing_usage_from, b.billing_usage_until, b.billing_billable_from, b.spend_limit_cents,
              b.browser_blocked_until, b.browser_block_reason,
              coalesce(b.billing_agent_metered, false) AS "billing_agent_metered!"
       FROM organizations o
       LEFT JOIN organization_billing b ON b.org_id = o.id
       WHERE o.id = $1"#,
    org
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(None);
  };
  let plan = Plan::parse(&row.plan);
  let assigned = row.assigned_plan.is_some();
  let subscribed = !assigned && row.billing_plan.is_some();
  let metered = state.billing.configured() && !assigned;
  let now = Utc::now();
  let (period_start, period_end) = match (row.billing_period_start, row.billing_period_end) {
    (Some(start), Some(end)) if subscribed => (start, end),
    _ => month_of(now),
  };
  let price = match state.billing.catalogue().await {
    Some(catalogue) if plan.purchasable() => catalogue.price(plan).cloned(),
    _ => None,
  };
  let agent = agent_use(
    state,
    org,
    (plan, row.billing_agent_metered),
    (period_start, period_end),
  )
  .await?;
  let trialing = subscribed && row.billing_status.as_deref() == Some("trialing");
  let used_seconds = if subscribed && !trialing {
    sqlx::query_scalar!(
      r#"SELECT ((SELECT coalesce(sum(seconds), 0) FROM billing_usage_reports
                  WHERE org_id = $1 AND meter = 'browser' AND hour >= date_trunc('hour', $2::timestamptz)
                    AND hour + interval '3599 seconds' < $3)
               + (SELECT coalesce(sum(worker_ms - reported_ms), 0) / 1000 FROM usage_hourly
                  WHERE org_id = $1 AND public AND browser <> '' AND worker_ms > reported_ms
                    AND hour >= $4))::bigint AS "seconds!""#,
      org,
      period_start,
      period_end,
      row.billing_billable_from.unwrap_or(period_start),
    )
    .fetch_one(&state.db)
    .await?
  } else {
    // Nothing of a trial is reported, so its meter is the rollup itself,
    // as it is off a subscription from when the last one ended.
    let from = if trialing {
      row.billing_usage_from.unwrap_or(period_start)
    } else {
      row
        .billing_usage_until
        .map_or(period_start, |until| until.max(period_start))
    };
    sqlx::query_scalar!(
      r#"SELECT (coalesce(sum(worker_ms), 0) / 1000)::bigint AS "seconds!" FROM usage_hourly
         WHERE org_id = $1 AND public AND browser <> '' AND hour >= $2 AND hour < $3"#,
      org,
      from,
      period_end,
    )
    .fetch_one(&state.db)
    .await?
  };
  let included_seconds = if !metered {
    None
  } else if subscribed {
    price.as_ref().map(PlanPrice::included_seconds)
  } else {
    plan.monthly_browser_minutes().map(|minutes| minutes * 60)
  };
  let blocked = match (row.browser_blocked_until, row.browser_block_reason.as_deref()) {
    (Some(until), Some(reason)) if until > now => BlockReason::parse(reason).map(|reason| Block { reason, until }),
    _ => None,
  };
  Ok(Some(Standing {
    slug: row.slug,
    name: row.name,
    plan,
    assigned,
    subscribed,
    has_customer: row.stripe_customer_id.is_some(),
    status: row.billing_status,
    trial_end: row.billing_trial_end,
    cancel_at: row.billing_cancel_at,
    past_due_since: row.billing_past_due_since,
    period_start,
    period_end,
    used_seconds,
    included_seconds,
    price,
    spend_limit: row.spend_limit_cents,
    blocked,
    agent,
  }))
}

/// The agent's cost over `period` on ferricheck's key, the part of it
/// billed past the credit, and the plan's terms for it.
async fn agent_use(
  state: &AppState,
  org: Uuid,
  (plan, metered): (Plan, bool),
  (from, to): (DateTime<Utc>, DateTime<Utc>),
) -> sqlx::Result<AgentUse> {
  let row = sqlx::query!(
    r#"SELECT coalesce(sum(cost_micros) FILTER (WHERE feature IN ('agent', 'triage')), 0)::bigint AS "spent!",
              coalesce(sum(overage_micros), 0)::bigint AS "overage!"
       FROM ai_calls WHERE org_id = $1 AND NOT own_key AND at >= $2 AND at < $3"#,
    org,
    from,
    to,
  )
  .fetch_one(&state.db)
  .await?;
  Ok(AgentUse {
    credit_cents: state.quotas.limits_for_plan(plan).agent_monthly_cents,
    spent_micros: row.spent,
    overage_micros: row.overage,
    metered,
    rate: state
      .billing
      .catalogue()
      .await
      .and_then(|catalogue| catalogue.agent.as_ref().map(|agent| agent.rate)),
  })
}

/// Reads the organization's meter and stores whether browser work on
/// public locations is refused. Tells its billing contacts, once a period,
/// when usage passes 80% and 100% of what is included and when a refusal
/// starts.
pub async fn recompute(state: &AppState, org: Uuid) -> anyhow::Result<()> {
  let Some(standing) = standing(state, org).await? else {
    return Ok(());
  };
  let due = standing.due_block();
  let mut tx = state.db.begin().await?;
  let before = sqlx::query!(
    "SELECT browser_blocked_until, browser_block_reason FROM organization_billing WHERE org_id = $1 FOR UPDATE",
    org,
  )
  .fetch_optional(&mut *tx)
  .await?;
  let next_until = due.map(|block| block.until);
  let next_reason = due.map(|block| block.reason.as_str());
  let changed = match before {
    Some(ref prev) => prev.browser_blocked_until != next_until || prev.browser_block_reason.as_deref() != next_reason,
    None => next_until.is_some() || next_reason.is_some(),
  };
  if changed {
    sqlx::query!(
      "INSERT INTO organization_billing (org_id, browser_blocked_until, browser_block_reason)
       VALUES ($1, $2, $3)
       ON CONFLICT (org_id) DO UPDATE SET
         browser_blocked_until = EXCLUDED.browser_blocked_until,
         browser_block_reason = EXCLUDED.browser_block_reason",
      org,
      next_until,
      next_reason,
    )
    .execute(&mut *tx)
    .await?;
    events::publish(
      &mut *tx,
      org,
      None,
      EventKind::BillingUpdated,
      json!({ "blocked": next_reason }),
    )
    .await?;
  }
  tx.commit().await?;
  let notice = match (due, standing.included_seconds) {
    (Some(block), _) => Some(Notice::Blocked(block.reason)),
    (None, Some(included)) if included > 0 && standing.used_seconds >= included => Some(Notice::Used(100)),
    (None, Some(included)) if included > 0 && standing.used_seconds * 100 >= included * 80 => Some(Notice::Used(80)),
    _ => None,
  };
  if let Some(notice) = notice {
    send(state, org, &standing, notice).await?;
  }
  Ok(())
}

/// What billing contacts are told by email.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
  /// This share of the included browser minutes is used.
  Used(u8),
  Blocked(BlockReason),
  PaymentFailed,
  TrialEnding,
}

impl Notice {
  fn key(self) -> String {
    match self {
      Self::Used(percent) => format!("usage_{percent}"),
      Self::Blocked(reason) => format!("blocked_{}", reason.as_str()),
      Self::PaymentFailed => "payment_failed".to_owned(),
      Self::TrialEnding => "trial_ending".to_owned(),
    }
  }
}

pub async fn notify(state: &AppState, org: Uuid, notice: Notice) -> anyhow::Result<()> {
  match standing(state, org).await? {
    Some(standing) => send(state, org, &standing, notice).await,
    None => Ok(()),
  }
}

fn minutes(seconds: i64) -> i64 {
  seconds / 60
}

fn compose(state: &AppState, standing: &Standing, notice: Notice) -> (String, String) {
  let org = &standing.name;
  let plan = standing.plan.name();
  let link = state.config.link(&format!("/{}/settings/billing", standing.slug));
  let ends = standing.period_end.format("%-d %B %Y");
  let used = minutes(standing.used_seconds);
  let included = minutes(standing.included_seconds.unwrap_or(0));
  let unaffected = "Checks without a browser and anything on your own runners keep running.";
  let (subject, body) = match notice {
    Notice::Used(percent) if standing.subscribed && !standing.trialing() => (
      format!("{org}: {percent}% of this period's browser minutes used"),
      if percent >= 100 {
        format!(
          "{org} has used the {included} browser minutes the {plan} plan includes this period, which ends on \
           {ends}. Browser work keeps running, and minutes beyond the included ones are billed at the plan's \
           per-minute price. A spend limit caps that."
        )
      } else {
        format!(
          "{org} has used {used} of the {included} browser minutes the {plan} plan includes this period, which \
           ends on {ends}. Minutes beyond the included ones are billed at the plan's per-minute price."
        )
      },
    ),
    Notice::Used(percent) => (
      format!("{org}: {percent}% of this period's browser minutes used"),
      format!(
        "{org} has used {used} of its {included} browser minutes on ferricheck's locations for the period ending \
         {ends}. When they are used up, browser checks, suites and sessions on those locations wait for the next \
         period. {unaffected}"
      ),
    ),
    Notice::Blocked(BlockReason::Allowance) => (
      format!("{org}: this month's browser minutes are used up"),
      format!(
        "{org} has used the {included} browser minutes the {plan} plan includes each month, so browser checks, \
         suites and sessions on ferricheck's locations wait until {ends}. To continue now, upgrade the plan or \
         run them on a private location. {unaffected}"
      ),
    ),
    Notice::Blocked(BlockReason::TrialAllowance) => (
      format!("{org}: the trial's browser minutes are used up"),
      format!(
        "{org} has used the {included} browser minutes its {plan} trial includes, so browser checks, suites and \
         sessions on ferricheck's locations wait until the trial ends on {ends}. To continue now, end the trial \
         and start the subscription from the billing page, or run them on a private location. {unaffected}"
      ),
    ),
    Notice::Blocked(BlockReason::SpendLimit) => (
      format!("{org}: the spend limit is reached"),
      format!(
        "Usage beyond the browser minutes the {plan} plan includes has reached the spend limit {org} set, so \
         browser checks, suites and sessions on ferricheck's locations wait until the period ends on {ends}. To \
         continue now, raise or remove the limit, or run them on a private location. {unaffected}"
      ),
    ),
    Notice::PaymentFailed => (
      format!("{org}: a payment for ferricheck failed"),
      format!(
        "The latest payment for {org}'s {plan} plan did not go through. The plan stays as it is while the \
         payment is retried; if every retry fails, the organization moves to the Free plan. Update the payment \
         method from the billing page."
      ),
    ),
    Notice::TrialEnding => (
      format!("{org}: the {plan} trial ends on {ends}"),
      format!(
        "{org}'s {plan} trial ends on {ends}. The subscription then starts and the first invoice is charged \
         to the payment method on file. To stay on the Free plan instead, cancel from the billing page before \
         then."
      ),
    ),
  };
  (subject, format!("{body}\n\n{link}\n"))
}

/// Queues `notice` for the organization's owners with a verified address,
/// unless they were told the same in this period already.
async fn send(state: &AppState, org: Uuid, standing: &Standing, notice: Notice) -> anyhow::Result<()> {
  let mut tx = state.db.begin().await?;
  let first = sqlx::query_scalar!(
    "INSERT INTO billing_notices (org_id, period_start, kind) VALUES ($1, $2, $3)
     ON CONFLICT DO NOTHING RETURNING org_id",
    org,
    standing.period_start,
    notice.key(),
  )
  .fetch_optional(&mut *tx)
  .await?
  .is_some();
  if first && state.mailer.configured() {
    let contacts = sqlx::query_scalar!(
      r#"SELECT u.email::text AS "email!" FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.org_id = $1 AND m.role = 'owner' AND m.suspended_at IS NULL AND u.email_verified_at IS NOT NULL"#,
      org
    )
    .fetch_all(&mut *tx)
    .await?;
    let (subject, text) = compose(state, standing, notice);
    for to in contacts {
      let mail = Mail {
        to,
        subject: subject.clone(),
        text: text.clone(),
        html: None,
      };
      mail::queue(&mut *tx, &state.crypto, mail::Kind::Billing, &mail).await?;
    }
  }
  tx.commit().await?;
  Ok(())
}

/// Refuses browser work on a public location the organization may not
/// start now, saying why and how to continue. Work on its own locations,
/// and every server without billing set up, passes.
pub async fn admit_browser(state: &AppState, org: Uuid, location: Uuid) -> ApiResult<()> {
  if !state.billing.configured() {
    return Ok(());
  }
  let Some(row) = sqlx::query!(
    r#"SELECT b.browser_block_reason, b.browser_blocked_until, coalesce(b.plan, 'free') AS "plan!",
              EXISTS (SELECT 1 FROM memberships m JOIN users u ON u.id = m.user_id
                      WHERE m.org_id = o.id AND m.role = 'owner' AND u.email_verified_at IS NOT NULL) AS "verified!"
       FROM organizations o
       LEFT JOIN organization_billing b ON b.org_id = o.id
       JOIN locations l ON l.id = $2
       WHERE o.id = $1 AND l.org_id IS NULL"#,
    org,
    location,
  )
  .fetch_optional(&state.db)
  .await?
  else {
    return Ok(());
  };
  if !row.verified {
    return Err(ApiError::Denied(
      "Browsers on ferricheck's locations start once an owner of this organization has confirmed their email \
       address: follow the link in the sign-up email, or send it again from your account. Checks without a \
       browser, and work on your own runners, run meanwhile."
        .to_owned(),
    ));
  }
  let Some((until, reason)) = row
    .browser_blocked_until
    .filter(|until| *until > Utc::now())
    .zip(row.browser_block_reason.as_deref().and_then(BlockReason::parse))
  else {
    return Ok(());
  };
  let ends = until.format("%-d %B %Y");
  let plan = Plan::parse(&row.plan).name();
  let elsewhere = "or run this on a private location. Checks without a browser keep running.";
  let message = match reason {
    BlockReason::Allowance => format!(
      "This month's browser minutes on the {plan} plan are used up, so browser work on ferricheck's locations \
       waits until {ends}. Upgrade in Settings, Billing to continue now, {elsewhere}"
    ),
    BlockReason::TrialAllowance => format!(
      "The browser minutes included in the {plan} trial are used up, so browser work on ferricheck's locations \
       waits until the trial ends on {ends}. Start the subscription in Settings, Billing to continue now, \
       {elsewhere}"
    ),
    BlockReason::SpendLimit => format!(
      "This organization's spend limit is reached, so browser work on ferricheck's locations waits until the \
       period ends on {ends}. Raise the limit in Settings, Billing to continue now, {elsewhere}"
    ),
  };
  Err(ApiError::PaymentRequired {
    code: reason.code(),
    message,
  })
}

/// Holds jobs just queued in a transaction to `admit_browser`: each is its
/// location and whether it needs a browser, as the jobs trigger decided.
/// An error leaves the caller to drop the transaction, queueing nothing.
pub async fn admit_queued(
  state: &AppState,
  org: Uuid,
  queued: impl IntoIterator<Item = (Uuid, bool)>,
) -> ApiResult<()> {
  let locations: std::collections::BTreeSet<Uuid> = queued
    .into_iter()
    .filter_map(|(location, browser)| browser.then_some(location))
    .collect();
  for location in locations {
    admit_browser(state, org, location).await?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::super::catalogue::Rate;
  use super::*;

  fn standing() -> Standing {
    let (period_start, period_end) = month_of(Utc::now());
    Standing {
      slug: "acme".to_owned(),
      name: "Acme".to_owned(),
      plan: Plan::Free,
      assigned: false,
      subscribed: false,
      has_customer: false,
      status: None,
      trial_end: None,
      cancel_at: None,
      past_due_since: None,
      period_start,
      period_end,
      used_seconds: 0,
      included_seconds: Some(3600),
      price: None,
      spend_limit: None,
      blocked: None,
      agent: AgentUse {
        credit_cents: 100,
        spent_micros: 0,
        overage_micros: 0,
        metered: false,
        rate: None,
      },
    }
  }

  fn paid(used_minutes: i64, limit: Option<i64>) -> Standing {
    Standing {
      plan: Plan::Pro,
      subscribed: true,
      status: Some("active".to_owned()),
      used_seconds: used_minutes * 60,
      included_seconds: Some(1500 * 60),
      spend_limit: limit,
      price: Some(PlanPrice {
        plan: Plan::Pro,
        base_price: "price_pro".to_owned(),
        usage_price: "price_pro_usage".to_owned(),
        currency: "usd".to_owned(),
        base_minor: 2900,
        interval: "month".to_owned(),
        included_minutes: 1500,
        overage: Rate::parse("0.2").unwrap(),
      }),
      agent: AgentUse {
        credit_cents: 1_000,
        spent_micros: 0,
        overage_micros: 0,
        metered: true,
        rate: Rate::parse("1.3"),
      },
      ..standing()
    }
  }

  #[test]
  fn months_end_where_the_next_begins() {
    let december = Utc.with_ymd_and_hms(2026, 12, 31, 23, 59, 59).unwrap();
    let (start, end) = month_of(december);
    assert_eq!(start, Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap());
    assert_eq!(end, Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap());
  }

  #[test]
  fn a_free_plan_stops_at_its_allowance() {
    let mut free = standing();
    free.used_seconds = 3599;
    assert_eq!(free.due_block(), None);
    free.used_seconds = 3600;
    assert_eq!(
      free.due_block(),
      Some(Block {
        reason: BlockReason::Allowance,
        until: free.period_end
      })
    );
    free.included_seconds = None;
    assert_eq!(free.due_block(), None, "not metered without billing");
  }

  #[test]
  fn a_paid_plan_stops_only_at_a_spend_limit() {
    assert_eq!(paid(9_000, None).due_block(), None);
    assert_eq!(paid(9_000, None).overage_minor(), 1_500);
    assert_eq!(paid(1_400, Some(0)).due_block(), None, "inside the included minutes");
    assert_eq!(
      paid(1_500, Some(0)).due_block().map(|block| block.reason),
      Some(BlockReason::SpendLimit),
      "a limit of nothing stops at the included minutes"
    );
    assert_eq!(paid(1_990, Some(100)).due_block(), None, "98 cents so far");
    assert_eq!(
      paid(2_000, Some(100)).due_block().map(|block| block.reason),
      Some(BlockReason::SpendLimit)
    );
  }

  #[test]
  fn the_agent_stops_at_its_credit_unless_a_paid_plan_bills_past_it() {
    let mut free = standing();
    free.agent.spent_micros = 999_999;
    assert_eq!(free.agent_stop(), None);
    free.agent.spent_micros = 1_000_000;
    assert_eq!(free.agent_stop(), Some(AgentStop::Credit), "Free stops at its dollar");

    let mut pro = paid(0, None);
    pro.agent.spent_micros = 25_000_000;
    pro.agent.overage_micros = 15_000_000;
    assert_eq!(pro.agent_stop(), None, "a paid plan carries on past its credit");
    assert_eq!(
      pro.agent_overage_minor(),
      1_950,
      "15 dollars of model cost at 1.3 cents a cent"
    );

    let mut trial = pro.clone();
    trial.status = Some("trialing".to_owned());
    assert_eq!(
      trial.agent_stop(),
      Some(AgentStop::Credit),
      "a trial stops at the credit"
    );
    assert_eq!(trial.agent_overage_minor(), 0, "and bills nothing");

    let mut unmetered = pro.clone();
    unmetered.agent.metered = false;
    assert_eq!(
      unmetered.agent_stop(),
      Some(AgentStop::Credit),
      "a subscription without the agent's price"
    );

    let mut limited = paid(1_600, Some(2_000));
    limited.agent.spent_micros = 25_000_000;
    limited.agent.overage_micros = 15_000_000;
    assert_eq!(limited.overage_minor(), 20, "100 minutes past at 0.2 cents");
    assert_eq!(
      limited.agent_stop(),
      None,
      "1,950 and 20 cents is under a 20 dollar limit"
    );
    limited.spend_limit = Some(1_970);
    assert_eq!(
      limited.agent_stop(),
      Some(AgentStop::SpendLimit),
      "both count against the limit"
    );
    assert_eq!(
      limited.due_block().map(|block| block.reason),
      Some(BlockReason::SpendLimit),
      "and browser work past its minutes stops with it"
    );
  }

  #[test]
  fn a_trial_stops_at_its_included_minutes_and_bills_nothing() {
    let mut trial = paid(1_500, None);
    trial.status = Some("trialing".to_owned());
    assert_eq!(
      trial.due_block().map(|block| block.reason),
      Some(BlockReason::TrialAllowance)
    );
    trial.used_seconds = 9_000 * 60;
    assert_eq!(trial.overage_minor(), 0);
  }
}
