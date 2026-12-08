//! An organization's plan follows its Stripe subscription. Every event
//! about a subscription makes the server read that subscription from
//! Stripe and store what it says now, so events that arrive late, twice or
//! out of order all end at the same state, and nothing a browser sends can
//! set a plan.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::catalogue::Catalogue;
use super::stripe::Failure;
use crate::api::audit;
use crate::cloud::plans::Plan;
use crate::error::{ApiError, ApiResult};
use crate::events::{self, EventKind};
use crate::state::AppState;

/// What a subscription says, as far as ferricheck acts on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
  pub id: String,
  pub customer: String,
  /// Stripe's status: `trialing`, `active`, `past_due`, `unpaid`,
  /// `canceled`, `incomplete`, `incomplete_expired` or `paused`.
  pub status: String,
  /// The plan its base price is, when the catalogue knows the price.
  pub plan: Option<Plan>,
  pub period_start: Option<DateTime<Utc>>,
  pub period_end: Option<DateTime<Utc>>,
  pub trial_end: Option<DateTime<Utc>>,
  /// When it ends, if it was cancelled ahead of time.
  pub cancel_at: Option<DateTime<Utc>>,
  pub started: Option<DateTime<Utc>>,
  /// The organization Checkout recorded on it.
  pub org: Option<Uuid>,
  /// Each item with its price, to swap prices on a plan change.
  pub items: Vec<(String, String)>,
  /// An item carries the agent's usage price, so the agent's cost past the
  /// plan's credit is billed.
  pub agent_metered: bool,
}

impl Snapshot {
  /// Paying, on trial, or late with a payment Stripe is still retrying:
  /// the plan holds. Anything else is the Free plan.
  #[must_use]
  pub fn entitled(&self) -> bool {
    matches!(self.status.as_str(), "active" | "trialing" | "past_due")
  }
}

fn time(value: &Value) -> Option<DateTime<Utc>> {
  value.as_i64().and_then(|seconds| DateTime::from_timestamp(seconds, 0))
}

/// Reads a Subscription object. The current period is the items' in the
/// pinned API version and the subscription's own in earlier ones.
#[must_use]
pub fn snapshot(subscription: &Value, catalogue: &Catalogue) -> Option<Snapshot> {
  let items: Vec<(String, String)> = subscription["items"]["data"].as_array().map_or_default(|items| {
    items
      .iter()
      .filter_map(|item| {
        Some((
          item["id"].as_str()?.to_owned(),
          item["price"]["id"].as_str()?.to_owned(),
        ))
      })
      .collect()
  });
  let first = &subscription["items"]["data"][0];
  let period = |field: &str| time(&first[field]).or_else(|| time(&subscription[field]));
  let period_end = period("current_period_end");
  Some(Snapshot {
    id: subscription["id"].as_str()?.to_owned(),
    customer: subscription["customer"].as_str()?.to_owned(),
    status: subscription["status"].as_str()?.to_owned(),
    plan: catalogue.plan_of(items.iter().map(|(_, price)| price.as_str())),
    period_start: period("current_period_start"),
    period_end,
    trial_end: time(&subscription["trial_end"]),
    cancel_at: time(&subscription["cancel_at"]).or_else(|| {
      subscription["cancel_at_period_end"]
        .as_bool()
        .unwrap_or(false)
        .then_some(period_end)
        .flatten()
    }),
    started: time(&subscription["start_date"]),
    org: subscription["metadata"]["org_id"]
      .as_str()
      .and_then(|id| id.parse().ok()),
    agent_metered: catalogue
      .agent
      .as_ref()
      .is_some_and(|agent| items.iter().any(|(_, price)| *price == agent.price)),
    items,
  })
}

/// Reads the subscription from Stripe and stores what it says for its
/// organization. `event` is what prompted it, for the audit log.
pub async fn sync(state: &AppState, subscription_id: &str, event: &str) -> ApiResult<()> {
  let (Some(stripe), Some(catalogue)) = (state.billing.stripe(), state.billing.catalogue().await) else {
    return Err(ApiError::NotConfigured(
      "billing is not set up on this server".to_owned(),
    ));
  };
  let subscription = match stripe.get(&format!("subscriptions/{subscription_id}")).await {
    Ok(subscription) => subscription,
    // An event about a subscription Stripe does not hold under this key,
    // such as another mode's: asking again would get the same answer.
    Err(Failure::Refused { status, message, .. }) => {
      tracing::warn!(
        subscription = subscription_id,
        status,
        message,
        "Stripe has no such subscription"
      );
      return Ok(());
    },
    Err(failure) => return Err(failure.into()),
  };
  let Some(snapshot) = snapshot(&subscription, &catalogue) else {
    return Err(ApiError::Unavailable(
      "billing: Stripe's subscription could not be read".to_owned(),
    ));
  };
  let org = match snapshot.org {
    Some(org) => Some(org),
    None => {
      sqlx::query_scalar!(
        "SELECT org_id FROM organization_billing WHERE stripe_customer_id = $1",
        snapshot.customer
      )
      .fetch_optional(&state.db)
      .await?
    },
  };
  let Some(org) = org else {
    tracing::warn!(
      subscription = snapshot.id,
      "a Stripe subscription names no organization here"
    );
    return Ok(());
  };
  apply(state, org, &snapshot, event).await
}

/// Enqueues a superseded active Stripe subscription for cancellation so
/// concurrent Checkout completions can never leave two subscriptions billing
/// the same organization.
async fn cancel_superseded(
  tx: &mut sqlx::PgConnection,
  org: Uuid,
  previous: Option<&str>,
  snapshot: &Snapshot,
) -> ApiResult<()> {
  let Some(previous) = previous.filter(|prev| snapshot.entitled() && *prev != snapshot.id) else {
    return Ok(());
  };
  tracing::warn!(
    org = %org,
    previous,
    current = %snapshot.id,
    "a new Stripe subscription replaced an active one; queuing the previous subscription for cancellation"
  );
  sqlx::query!(
    "INSERT INTO billing_cancellations (subscription, org_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    previous,
    org,
  )
  .execute(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(org),
    audit::Actor::SYSTEM,
    "billing.cancellation_requested",
    previous,
    json!({ "subscription": previous, "replacedBy": snapshot.id, "reason": "superseded subscription" }),
  )
  .await?;
  Ok(())
}

/// Stores `snapshot` as the organization's billing state. A subscription
/// that ended after another replaced it changes nothing.
#[allow(
  clippy::too_many_lines,
  reason = "applies a Stripe subscription snapshot atomically inside one transaction"
)]
pub async fn apply(state: &AppState, org: Uuid, snapshot: &Snapshot, event: &str) -> ApiResult<()> {
  let mut tx = state.db.begin().await?;
  let exists = sqlx::query_scalar!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", org)
    .fetch_optional(&mut *tx)
    .await?;
  if exists.is_none() {
    return Ok(());
  }
  sqlx::query!(
    "INSERT INTO organization_billing (org_id) VALUES ($1) ON CONFLICT (org_id) DO NOTHING",
    org,
  )
  .execute(&mut *tx)
  .await?;
  let before = sqlx::query!(
    "SELECT plan, billing_plan, stripe_subscription_id, billing_status, billing_cancel_at, billing_usage_from,
            billing_usage_until, billing_billable_from, billing_past_due_since
     FROM organization_billing WHERE org_id = $1 FOR UPDATE",
    org
  )
  .fetch_one(&mut *tx)
  .await?;
  let entitled = snapshot.entitled();
  let same = before.stripe_subscription_id.as_deref() == Some(snapshot.id.as_str());
  if !entitled && !same && before.stripe_subscription_id.is_some() {
    return Ok(());
  }
  cancel_superseded(&mut tx, org, before.stripe_subscription_id.as_deref(), snapshot).await?;
  let plan = if entitled {
    snapshot.plan.map(Plan::as_str).or_else(|| {
      tracing::error!(
        subscription = snapshot.id,
        "a subscription's price is none of the configured plans' base prices; the organization's plan is left as it is"
      );
      before.billing_plan.as_deref().filter(|_| same)
    })
  } else {
    None
  };
  let now = Utc::now();
  let usage_from = if entitled {
    before
      .billing_usage_from
      .filter(|_| same)
      .or(snapshot.started)
      .or(Some(now))
  } else {
    before.billing_usage_from
  };
  // A trial's usage is never billed: billing begins with the first hour
  // that starts once the trial is over, however the trial ended.
  let billable_from = if entitled {
    usage_from.max(snapshot.trial_end)
  } else {
    before.billing_billable_from
  };
  let usage_until = if entitled {
    None
  } else {
    before
      .billing_usage_until
      .or_else(|| before.billing_plan.is_some().then_some(now))
  };
  let past_due_since = (snapshot.status == "past_due").then(|| before.billing_past_due_since.unwrap_or(now));
  let cancel_at = snapshot.cancel_at.filter(|_| entitled);
  let after = sqlx::query_scalar!(
    "UPDATE organization_billing SET
       billing_plan = $2, stripe_customer_id = $3, stripe_subscription_id = $4, billing_status = $5,
       billing_period_start = $6, billing_period_end = $7, billing_trial_end = $8, billing_cancel_at = $9,
       billing_usage_from = $10, billing_usage_until = $11, billing_past_due_since = $12,
       billing_billable_from = $13, billing_agent_metered = $14
     WHERE org_id = $1 RETURNING plan",
    org,
    plan,
    snapshot.customer,
    entitled.then_some(snapshot.id.as_str()),
    snapshot.status,
    snapshot.period_start.filter(|_| entitled),
    snapshot.period_end.filter(|_| entitled),
    snapshot.trial_end.filter(|_| entitled && snapshot.status == "trialing"),
    cancel_at,
    usage_from,
    usage_until,
    past_due_since,
    billable_from,
    entitled && snapshot.agent_metered,
  )
  .fetch_one(&mut *tx)
  .await?;
  let changed = after != before.plan
    || before.billing_status.as_deref() != Some(snapshot.status.as_str())
    || before.billing_cancel_at != cancel_at;
  if changed {
    audit::write(
      &mut *tx,
      audit::Scope::Org(org),
      audit::Actor::SYSTEM,
      "billing.changed",
      &after,
      json!({ "event": event, "status": snapshot.status, "from": before.plan, "cancelAt": cancel_at }),
    )
    .await?;
    events::publish(&mut *tx, org, None, EventKind::BillingUpdated, json!({ "plan": after })).await?;
  }
  tx.commit().await?;
  if snapshot.status == "past_due" && before.billing_past_due_since.is_none() {
    super::meter::notify(state, org, super::meter::Notice::PaymentFailed).await?;
  }
  super::meter::recompute(state, org).await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::super::catalogue::{AgentPrice, Meter, PlanPrice, Rate};
  use super::*;

  fn catalogue() -> Catalogue {
    Catalogue {
      prices: vec![PlanPrice {
        plan: Plan::Team,
        base_price: "price_team".to_owned(),
        usage_price: "price_team_usage".to_owned(),
        currency: "usd".to_owned(),
        base_minor: 9900,
        interval: "month".to_owned(),
        included_minutes: 6000,
        overage: Rate::parse("0.15").unwrap(),
      }],
      meter: Meter {
        id: "mtr_1".to_owned(),
        event_name: "browser_minutes".to_owned(),
        customer_key: "stripe_customer_id".to_owned(),
        value_key: "value".to_owned(),
      },
      agent: Some(AgentPrice {
        price: "price_agent".to_owned(),
        rate: Rate::parse("1.3").unwrap(),
        meter: Meter {
          id: "mtr_2".to_owned(),
          event_name: "agent_cents".to_owned(),
          customer_key: "stripe_customer_id".to_owned(),
          value_key: "value".to_owned(),
        },
      }),
    }
  }

  #[test]
  fn a_subscription_names_its_plan_by_price_and_its_period_by_item() {
    let subscription = json!({
      "id": "sub_1", "customer": "cus_1", "status": "trialing", "start_date": 1_700_000_000,
      "trial_end": 1_701_209_600, "cancel_at": null, "cancel_at_period_end": true,
      "metadata": { "org_id": "0196f1a0-0000-7000-8000-000000000001" },
      "items": { "data": [
        { "id": "si_usage", "price": { "id": "price_team_usage" },
          "current_period_start": 1_700_000_000, "current_period_end": 1_701_209_600 },
        { "id": "si_base", "price": { "id": "price_team" } },
      ] },
    });
    let snapshot = snapshot(&subscription, &catalogue()).unwrap();
    assert_eq!(snapshot.plan, Some(Plan::Team));
    assert!(snapshot.entitled());
    assert_eq!(snapshot.period_end, DateTime::from_timestamp(1_701_209_600, 0));
    assert_eq!(snapshot.cancel_at, snapshot.period_end, "cancelled at the period's end");
    assert_eq!(snapshot.items.len(), 2);
    assert!(snapshot.org.is_some());
    assert!(!snapshot.agent_metered, "no item carries the agent's price");
    let mut metered = subscription.clone();
    metered["items"]["data"]
      .as_array_mut()
      .unwrap()
      .push(json!({ "id": "si_agent", "price": { "id": "price_agent" } }));
    assert!(super::snapshot(&metered, &catalogue()).unwrap().agent_metered);

    let older = json!({ "id": "sub_2", "customer": "cus_1", "status": "unpaid",
      "current_period_start": 1, "current_period_end": 2,
      "items": { "data": [{ "id": "si_1", "price": { "id": "price_other" } }] } });
    let snapshot = super::snapshot(&older, &catalogue()).unwrap();
    assert_eq!(snapshot.plan, None, "a price no plan names");
    assert!(!snapshot.entitled());
    assert_eq!(snapshot.period_end, DateTime::from_timestamp(2, 0));
    assert_eq!(snapshot.cancel_at, None);
  }
}
