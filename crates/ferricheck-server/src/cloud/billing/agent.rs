//! What the built-in agent may spend. Its model cost is metered against the
//! plan's agent credit each billing period (the calendar month off a
//! subscription), separately from the one-call explanations' count. Past
//! the credit, a paid plan whose subscription carries the agent's price
//! carries on and the rest is billed through the agent's meter, up to the
//! organization's spend limit; any other plan, and a trial, stops until the
//! next period. An organization calling with its own Anthropic key is not
//! metered at all.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::meter::{self, AgentStop};
use crate::ai::{Error, Key};
use crate::state::AppState;

/// How a call's cost is split between the credit and what is billed past
/// it: the period's start, from which spending counts, and the credit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Billed {
  pub from: DateTime<Utc>,
  pub credit_micros: i64,
}

/// The key the organization's agent calls with, if it may spend now: its
/// own key always, the server's within the plan's credit or past it where
/// that is billed.
///
/// # Errors
/// [`Error::CreditSpent`] or [`Error::SpendLimit`], or the key's.
pub async fn credit(state: &AppState, org: Uuid) -> Result<Key, Error> {
  let mut key = state.ai.key_for(org).await?;
  if key.own || !state.quotas.plans_active() {
    return Ok(key);
  }
  if state.quotas.requires_verified_owner() {
    state.ai.require_verified_owner(org).await?;
  }
  let standing = meter::standing(state, org)
    .await?
    .ok_or_else(|| Error::Internal(anyhow::anyhow!("no such organization")))?;
  if standing.agent_billed() {
    key.billed = Some(Billed {
      from: standing.period_start,
      credit_micros: i64::from(standing.agent.credit_cents) * 10_000,
    });
  }
  match standing.agent_stop() {
    None => Ok(key),
    Some(AgentStop::Credit) => Err(Error::CreditSpent {
      spent_micros: standing.agent.spent_micros,
      credit_cents: standing.agent.credit_cents,
      renews: standing.period_end.date_naive(),
      paid: standing.plan.purchasable(),
    }),
    Some(AgentStop::SpendLimit) => Err(Error::SpendLimit(format!(
      "this organization reached its spend limit for the billing period; the agent carries on when it renews on {}, or \
       when an owner raises the limit in the billing settings",
      standing.period_end.date_naive()
    ))),
  }
}

/// [`credit`], and the plan's model calls an hour.
///
/// # Errors
/// As [`credit`], or [`Error::RateLimited`].
pub async fn allowance(state: &AppState, org: Uuid) -> Result<Key, Error> {
  let key = credit(state, org).await?;
  state.ai.hourly(org).await?;
  Ok(key)
}
