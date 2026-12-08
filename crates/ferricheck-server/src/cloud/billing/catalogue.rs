//! What the paid plans cost, read from the Stripe prices the deployment
//! names: a base price for the subscription and a metered price whose first
//! tier is the browser minutes the plan includes and whose second is what a
//! minute beyond them costs; and, optionally, the agent's usage price on a
//! meter of its own, per cent of model cost past a plan's credit. Stripe is
//! the only place a price is written, so what the pricing page shows is
//! what an invoice charges.

use serde_json::Value;

use super::stripe::Stripe;
use crate::cloud::plans::Plan;

/// Stripe prices carry up to 12 decimal places of a minor unit.
const SCALE: i128 = 1_000_000_000_000;

/// A price per browser minute in the currency's minor units, held exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate(i128);

impl Rate {
  /// Reads Stripe's `unit_amount_decimal`.
  #[must_use]
  pub fn parse(text: &str) -> Option<Self> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if (whole.is_empty() && fraction.is_empty()) || fraction.len() > 12 {
      return None;
    }
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(whole) || !digits(fraction) {
      return None;
    }
    let whole: i128 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let padded = format!("{fraction:0<12}");
    let fraction: i128 = padded.parse().ok()?;
    whole.checked_mul(SCALE)?.checked_add(fraction).map(Self)
  }

  /// What `seconds` of browser time cost, to the nearest minor unit.
  #[must_use]
  pub fn cost(self, seconds: i64) -> i64 {
    self.cost_of(seconds, 60)
  }

  /// What model cost of `micros` millionths of a dollar costs at a price
  /// per cent of it, to the nearest minor unit.
  #[must_use]
  pub fn cost_of_micros(self, micros: i64) -> i64 {
    self.cost_of(micros, 10_000)
  }

  /// `units` at this price for every `per` of them.
  fn cost_of(self, units: i64, per: i64) -> i64 {
    let per = i128::from(per) * SCALE;
    let amount = (self.0 * i128::from(units.max(0)) + per / 2) / per;
    i64::try_from(amount).unwrap_or(i64::MAX)
  }

  #[must_use]
  pub const fn is_zero(self) -> bool {
    self.0 == 0
  }

  /// As Stripe writes it, without trailing zeros.
  #[must_use]
  pub fn decimal(self) -> String {
    let fraction = format!("{:012}", self.0 % SCALE);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
      (self.0 / SCALE).to_string()
    } else {
      format!("{}.{fraction}", self.0 / SCALE)
    }
  }
}

/// One paid plan's prices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanPrice {
  pub plan: Plan,
  pub base_price: String,
  pub usage_price: String,
  /// ISO code, lower case, as Stripe gives it.
  pub currency: String,
  /// The subscription's price each interval, in minor units.
  pub base_minor: i64,
  /// `month` or `year`.
  pub interval: String,
  pub included_minutes: i64,
  pub overage: Rate,
}

impl PlanPrice {
  #[must_use]
  pub const fn included_seconds(&self) -> i64 {
    self.included_minutes * 60
  }

  /// What browser time beyond the included minutes costs.
  #[must_use]
  pub fn overage_minor(&self, used_seconds: i64) -> i64 {
    self.overage.cost(used_seconds - self.included_seconds())
  }
}

/// The meter the usage prices bill from, and how its events are shaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meter {
  pub id: String,
  pub event_name: String,
  pub customer_key: String,
  pub value_key: String,
}

/// The agent's usage price: each cent of model cost past a plan's credit,
/// on a meter of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPrice {
  pub price: String,
  /// Per cent of model cost, in the currency's minor units.
  pub rate: Rate,
  pub meter: Meter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
  pub prices: Vec<PlanPrice>,
  pub meter: Meter,
  pub agent: Option<AgentPrice>,
}

/// The prices a deployment names for one plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configured {
  pub plan: Plan,
  pub base_price: String,
  pub usage_price: String,
}

impl Catalogue {
  #[must_use]
  pub fn price(&self, plan: Plan) -> Option<&PlanPrice> {
    self.prices.iter().find(|price| price.plan == plan)
  }

  /// The plan a subscription pays for, by any of its items' prices.
  #[must_use]
  pub fn plan_of<'a>(&self, mut price_ids: impl Iterator<Item = &'a str>) -> Option<Plan> {
    price_ids.find_map(|id| {
      self
        .prices
        .iter()
        .find(|price| price.base_price == id)
        .map(|price| price.plan)
    })
  }

  /// Reads every configured price and the meters behind them. An error
  /// names the price and what is wrong with it.
  pub async fn load(stripe: &Stripe, configured: &[Configured], agent: Option<&str>) -> Result<Self, String> {
    let mut prices = Vec::new();
    let mut meter_id: Option<String> = None;
    for plan in configured {
      let base = fetch_price(stripe, &plan.base_price).await?;
      let usage = fetch_price(stripe, &plan.usage_price).await?;
      let (price, meter) = plan_price(plan, &base, &usage)?;
      match &meter_id {
        Some(first) if *first != meter => {
          return Err(format!(
            "{} bills from meter {meter} and another plan's usage price from {first}; every plan bills from one meter",
            plan.usage_price
          ));
        },
        _ => meter_id = Some(meter),
      }
      prices.push(price);
    }
    let meter_id = meter_id.ok_or_else(|| "no plan has prices configured".to_owned())?;
    let meter = fetch_meter(stripe, &meter_id).await?;
    let agent = match agent {
      Some(id) => {
        let price = fetch_price(stripe, id).await?;
        let (rate, agent_meter) = agent_price(id, &price, &prices[0].currency, &prices[0].interval)?;
        if agent_meter == meter_id {
          return Err(format!(
            "{id} bills from {meter_id}, the browser minutes' meter; the agent's price needs a meter of its own"
          ));
        }
        Some(AgentPrice {
          price: id.to_owned(),
          rate,
          meter: fetch_meter(stripe, &agent_meter).await?,
        })
      },
      None => None,
    };
    Ok(Self { prices, meter, agent })
  }
}

async fn fetch_price(stripe: &Stripe, id: &str) -> Result<Value, String> {
  stripe
    .get(&format!("prices/{id}?expand%5B%5D=tiers"))
    .await
    .map_err(|error| format!("price {id}: {error}"))
}

async fn fetch_meter(stripe: &Stripe, id: &str) -> Result<Meter, String> {
  let meter = stripe
    .get(&format!("billing/meters/{id}"))
    .await
    .map_err(|error| format!("meter {id}: {error}"))?;
  meter_of(id, &meter)
}

/// The agent's price: metered, per unit, in the plans' currency and
/// interval. Answers its rate and its meter.
pub fn agent_price(id: &str, price: &Value, currency: &str, interval: &str) -> Result<(Rate, String), String> {
  if price["recurring"]["usage_type"].as_str() != Some("metered") {
    return Err(format!("{id} must be a usage-based price on a meter"));
  }
  if price["billing_scheme"].as_str() != Some("per_unit") {
    return Err(format!(
      "{id} must be priced per unit: each unit is a cent of model cost"
    ));
  }
  if price["currency"].as_str() != Some(currency) {
    return Err(format!("{id} is not in {currency}, the plans' currency"));
  }
  if price["recurring"]["interval"].as_str() != Some(interval) {
    return Err(format!("{id} does not bill each {interval}, as the plans do"));
  }
  let rate = price["unit_amount_decimal"]
    .as_str()
    .and_then(Rate::parse)
    .ok_or_else(|| format!("{id} has no unit amount"))?;
  let meter = price["recurring"]["meter"]
    .as_str()
    .ok_or_else(|| format!("{id} is not attached to a meter"))?;
  Ok((rate, meter.to_owned()))
}

fn meter_of(id: &str, meter: &Value) -> Result<Meter, String> {
  if meter["status"].as_str().is_some_and(|status| status != "active") {
    return Err(format!("meter {id} is not active"));
  }
  if meter["default_aggregation"]["formula"].as_str() != Some("sum") {
    return Err(format!(
      "meter {id} must aggregate by sum: each event is an hour's usage"
    ));
  }
  let text = |value: &Value, default: &str| value.as_str().unwrap_or(default).to_owned();
  Ok(Meter {
    id: id.to_owned(),
    event_name: meter["event_name"]
      .as_str()
      .ok_or_else(|| format!("meter {id} has no event name"))?
      .to_owned(),
    customer_key: text(&meter["customer_mapping"]["event_payload_key"], "stripe_customer_id"),
    value_key: text(&meter["value_settings"]["event_payload_key"], "value"),
  })
}

/// A plan's prices from its two Stripe Price objects, and the meter the
/// usage price bills from.
pub fn plan_price(plan: &Configured, base: &Value, usage: &Value) -> Result<(PlanPrice, String), String> {
  let base_id = &plan.base_price;
  let usage_id = &plan.usage_price;
  if base["recurring"]["usage_type"].as_str() != Some("licensed") {
    return Err(format!(
      "{base_id} must be a recurring flat price: it is the subscription's base"
    ));
  }
  let base_minor = base["unit_amount"]
    .as_i64()
    .ok_or_else(|| format!("{base_id} has no unit amount"))?;
  let interval = base["recurring"]["interval"]
    .as_str()
    .ok_or_else(|| format!("{base_id} has no billing interval"))?;
  let currency = base["currency"]
    .as_str()
    .ok_or_else(|| format!("{base_id} has no currency"))?;
  if usage["recurring"]["usage_type"].as_str() != Some("metered") {
    return Err(format!("{usage_id} must be a usage-based price on a meter"));
  }
  let meter = usage["recurring"]["meter"]
    .as_str()
    .ok_or_else(|| format!("{usage_id} is not attached to a meter"))?;
  if usage["currency"].as_str() != Some(currency) {
    return Err(format!("{usage_id} and {base_id} are in different currencies"));
  }
  if usage["recurring"]["interval"].as_str() != Some(interval) {
    return Err(format!("{usage_id} and {base_id} bill at different intervals"));
  }
  let rate = |value: &Value, what: &str| {
    value
      .as_str()
      .and_then(Rate::parse)
      .ok_or_else(|| format!("{usage_id} has no {what}"))
  };
  let (included_minutes, overage) = match usage["billing_scheme"].as_str() {
    Some("per_unit") => (0, rate(&usage["unit_amount_decimal"], "unit amount")?),
    Some("tiered") => {
      let tiers = usage["tiers"]
        .as_array()
        .filter(|tiers| tiers.len() == 2 && usage["tiers_mode"].as_str() == Some("graduated"))
        .ok_or_else(|| {
          format!("{usage_id} must have two graduated tiers: the included minutes at 0, then the price of a minute")
        })?;
      let free = |tier: &Value| {
        tier["unit_amount_decimal"]
          .as_str()
          .and_then(Rate::parse)
          .is_some_and(Rate::is_zero)
          && tier["flat_amount"].as_i64().unwrap_or(0) == 0
      };
      let included = tiers[0]["up_to"]
        .as_i64()
        .filter(|_| free(&tiers[0]))
        .ok_or_else(|| format!("{usage_id}'s first tier must be the included minutes, priced at 0 with no flat fee"))?;
      if !tiers[1]["up_to"].is_null() || tiers[1]["flat_amount"].as_i64().unwrap_or(0) != 0 {
        return Err(format!("{usage_id}'s second tier must be open-ended with no flat fee"));
      }
      (included, rate(&tiers[1]["unit_amount_decimal"], "price for a minute")?)
    },
    _ => return Err(format!("{usage_id} has an unknown billing scheme")),
  };
  Ok((
    PlanPrice {
      plan: plan.plan,
      base_price: base_id.clone(),
      usage_price: usage_id.clone(),
      currency: currency.to_owned(),
      base_minor,
      interval: interval.to_owned(),
      included_minutes,
      overage,
    },
    meter.to_owned(),
  ))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  fn configured() -> Configured {
    Configured {
      plan: Plan::Pro,
      base_price: "price_base".to_owned(),
      usage_price: "price_usage".to_owned(),
    }
  }

  fn base() -> Value {
    json!({ "currency": "usd", "unit_amount": 2900,
            "recurring": { "interval": "month", "usage_type": "licensed" } })
  }

  fn usage(tiers: &Value) -> Value {
    json!({ "currency": "usd", "billing_scheme": "tiered", "tiers_mode": "graduated", "tiers": tiers,
            "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_1" } })
  }

  #[test]
  fn rates_are_exact() {
    let rate = Rate::parse("0.2").unwrap();
    assert_eq!(rate.decimal(), "0.2");
    assert_eq!(rate.cost(60), 0, "a fifth of a cent rounds to none");
    assert_eq!(rate.cost(150 * 60), 30);
    assert_eq!(rate.cost(-5), 0);
    assert_eq!(Rate::parse("0.15").unwrap().cost(1_000 * 60), 150);
    assert_eq!(Rate::parse("3").unwrap().decimal(), "3");
    assert_eq!(Rate::parse("0.000000000001").unwrap().decimal(), "0.000000000001");
    assert_eq!(Rate::parse("0.3333").unwrap().cost(3 * 60), 1);
    for bad in ["", ".", "-1", "1e3", "0.0000000000001", "1,5"] {
      assert!(Rate::parse(bad).is_none(), "{bad}");
    }
  }

  #[test]
  fn a_plan_reads_its_included_minutes_and_rate_from_the_tiers() {
    let tiers = json!([
      { "up_to": 1500, "unit_amount_decimal": "0", "flat_amount": null },
      { "up_to": null, "unit_amount_decimal": "0.2", "flat_amount": null },
    ]);
    let (price, meter) = plan_price(&configured(), &base(), &usage(&tiers)).unwrap();
    assert_eq!(meter, "mtr_1");
    assert_eq!(
      (
        price.base_minor,
        price.included_minutes,
        price.overage.decimal().as_str()
      ),
      (2900, 1500, "0.2")
    );
    assert_eq!(price.overage_minor(1_500 * 60), 0);
    assert_eq!(price.overage_minor(2_500 * 60), 200);
  }

  #[test]
  fn the_agent_price_is_per_cent_of_model_cost_on_its_own_meter() {
    let price = json!({ "currency": "usd", "billing_scheme": "per_unit", "unit_amount_decimal": "1.3",
      "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_agent" } });
    let (rate, meter) = agent_price("price_agent", &price, "usd", "month").unwrap();
    assert_eq!((rate.decimal().as_str(), meter.as_str()), ("1.3", "mtr_agent"));
    assert_eq!(rate.cost_of_micros(1_000_000), 130, "a dollar of model cost bills 1.30");
    assert_eq!(
      rate.cost_of_micros(5_000),
      1,
      "half a cent bills 0.65 of a cent, rounded"
    );
    assert_eq!(rate.cost_of_micros(-1), 0);
    let mut tiered = price.clone();
    tiered["billing_scheme"] = json!("tiered");
    assert!(
      agent_price("price_agent", &tiered, "usd", "month")
        .unwrap_err()
        .contains("per unit")
    );
    assert!(
      agent_price("price_agent", &price, "eur", "month")
        .unwrap_err()
        .contains("currency")
    );
    assert!(
      agent_price("price_agent", &price, "usd", "year")
        .unwrap_err()
        .contains("each year")
    );
  }

  #[test]
  fn a_price_of_another_shape_is_refused_by_name() {
    let charged = json!([
      { "up_to": 1500, "unit_amount_decimal": "0.1" },
      { "up_to": null, "unit_amount_decimal": "0.2" },
    ]);
    let error = plan_price(&configured(), &base(), &usage(&charged)).unwrap_err();
    assert!(error.contains("price_usage") && error.contains("first tier"), "{error}");
    let mut licensed = usage(&charged);
    licensed["recurring"]["usage_type"] = json!("licensed");
    assert!(
      plan_price(&configured(), &base(), &licensed)
        .unwrap_err()
        .contains("usage-based")
    );
    let mut euros = usage(&json!([]));
    euros["currency"] = json!("eur");
    assert!(
      plan_price(&configured(), &base(), &euros)
        .unwrap_err()
        .contains("currencies")
    );
    let per_unit = json!({ "currency": "usd", "billing_scheme": "per_unit", "unit_amount_decimal": "0.5",
      "recurring": { "interval": "month", "usage_type": "metered", "meter": "mtr_1" } });
    let (price, _) = plan_price(&configured(), &base(), &per_unit).unwrap();
    assert_eq!(price.included_minutes, 0);
  }
}
