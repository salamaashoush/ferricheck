//! Plans and billing over HTTP: the public plan catalogue, an
//! organization's billing summary, Checkout for Pro or Team, changing
//! between them, cancelling and resuming, the spend limit, the Customer
//! Portal, and the signed webhook through which Stripe moves an
//! organization's plan. The plan is only ever set from what Stripe
//! reports, never from the browser.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::OrgAction;
use crate::api::audit;
use crate::auth::{Actor, Auth, Client, OrgAccess};
use crate::cloud::billing::catalogue::Catalogue;
use crate::cloud::billing::meter::{self, BlockReason, Notice, Standing};
use crate::cloud::billing::stripe::Stripe;
use crate::cloud::billing::subscription::{self, Snapshot};
use crate::cloud::plans::{Limits, Plan};
use crate::error::{ApiError, ApiResult};
use crate::events::{self, EventKind};
use crate::extract::{Json, Path};
use crate::state::AppState;
use uuid::Uuid;

/// Signatures older than this are replays.
const TOLERANCE_SECONDS: i64 = 300;

pub fn router() -> OpenApiRouter<AppState> {
  OpenApiRouter::new()
    .routes(routes!(plans))
    .routes(routes!(summary))
    .routes(routes!(checkout))
    .routes(routes!(change_plan))
    .routes(routes!(cancel))
    .routes(routes!(resume))
    .routes(routes!(end_trial))
    .routes(routes!(set_spend_limit))
    .routes(routes!(portal))
    .routes(routes!(webhook))
    .routes(routes!(set_plan))
    .routes(routes!(retry_reports))
}

/// What a paid plan costs, as its Stripe prices say.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanPrice {
  /// ISO 4217, lower case.
  pub currency: String,
  /// The subscription each interval, in the currency's minor units.
  pub base_minor: i64,
  /// `month` or `year`.
  pub interval: String,
  /// Browser minutes on public locations included each interval.
  pub included_minutes: i64,
  /// A browser minute beyond the included ones, in minor units, as a
  /// decimal: `0.2` is a fifth of a cent.
  pub overage_per_minute: String,
  /// A cent of the agent's model cost past the plan's credit, in minor
  /// units, as a decimal; absent when it is not billed.
  pub agent_per_cent: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
  pub id: Plan,
  pub name: String,
  pub limits: Limits,
  /// Bought through Checkout on this server.
  pub purchasable: bool,
  /// Arranged with the operator rather than bought.
  pub assigned: bool,
  /// Browser minutes on public locations each month or billing interval;
  /// absent where they are not metered.
  pub browser_minutes: Option<i64>,
  pub price: Option<PlanPrice>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanCatalogue {
  /// This server takes payments. Without it there are no prices and
  /// nothing is metered against an allowance.
  pub billing: bool,
  /// Days a first subscription is free.
  pub trial_days: u32,
  /// Where to ask about a plan arranged with the operator: a `mailto:` or
  /// `https:` address.
  pub contact: Option<String>,
  /// This server pages people by SMS and voice call.
  pub phone_paging: bool,
  pub plans: Vec<PlanEntry>,
}

fn price_view(price: &crate::cloud::billing::catalogue::PlanPrice, catalogue: &Catalogue) -> PlanPrice {
  PlanPrice {
    currency: price.currency.clone(),
    base_minor: price.base_minor,
    interval: price.interval.clone(),
    included_minutes: price.included_minutes,
    overage_per_minute: price.overage.decimal(),
    agent_per_cent: catalogue.agent.as_ref().map(|agent| agent.rate.decimal()),
  }
}

async fn catalogue_view(state: &AppState) -> PlanCatalogue {
  let prices = state.billing.catalogue().await;
  let billing = prices.is_some();
  PlanCatalogue {
    billing,
    trial_days: state.billing.trial_days(),
    contact: state.config.sales_contact.as_deref().map(|contact| {
      if contact.contains("://") || contact.starts_with("mailto:") {
        contact.to_owned()
      } else {
        format!("mailto:{contact}")
      }
    }),
    phone_paging: state.twilio.is_some(),
    plans: Plan::ALL
      .into_iter()
      .map(|plan| {
        let price = prices
          .as_deref()
          .and_then(|prices| prices.price(plan).map(|price| price_view(price, prices)));
        PlanEntry {
          id: plan,
          name: plan.name().to_owned(),
          limits: plan.limits().detail_on(state.config.detail_days()),
          purchasable: price.is_some(),
          assigned: plan == Plan::Enterprise,
          browser_minutes: match &price {
            Some(price) => Some(price.included_minutes),
            None => plan.monthly_browser_minutes().filter(|_| billing),
          },
          price,
        }
      })
      .collect(),
  }
}

/// List the plans.
///
/// Every plan with its limits and, where this server takes payments, its
/// price and included browser minutes as Stripe has them. Public and
/// cacheable.
#[utoipa::path(get, path = "/api/v1/public/plans", tag = "organizations",
  responses((status = 200, body = PlanCatalogue)))]
async fn plans(State(state): State<AppState>) -> ([(http::HeaderName, HeaderValue); 1], Json<PlanCatalogue>) {
  (
    [(CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"))],
    Json(catalogue_view(&state).await),
  )
}

/// Who decides the organization's plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanSource {
  /// Nobody: the Free plan every organization starts on.
  Default,
  /// A Stripe subscription.
  Subscription,
  /// The server's operator.
  Operator,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BillingMeter {
  /// Browser time on public locations this period, in seconds.
  pub browser_seconds: i64,
  /// What the plan includes this period; absent when the organization is
  /// not metered.
  pub included_seconds: Option<i64>,
}

/// The agent's model cost this period, on ferricheck's key, against the
/// plan's credit.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentMeter {
  pub credit_cents: u32,
  /// Millionths of a dollar.
  pub spent_micros: i64,
  /// The part past the credit that is billed, in millionths of a dollar.
  pub billed_micros: i64,
  /// The agent carries on past the credit and the cost beyond it is
  /// billed; otherwise it stops there until the next period.
  pub billed: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedBill {
  pub currency: String,
  pub base_minor: i64,
  /// Usage beyond the included minutes so far, at the plan's price.
  pub overage_minor: i64,
  /// The agent's cost past its credit so far, at the agent's price.
  pub agent_minor: i64,
  pub total_minor: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BillingBlock {
  pub reason: BlockReason,
  /// When browser work on public locations starts again by itself.
  pub until: DateTime<Utc>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BillingSummary {
  /// This server takes payments.
  pub billing_configured: bool,
  pub plan: Plan,
  pub source: PlanSource,
  /// Stripe's subscription status, as last reported.
  pub status: Option<String>,
  pub trial_end: Option<DateTime<Utc>>,
  /// When the subscription ends, if it was cancelled.
  pub cancel_at: Option<DateTime<Utc>>,
  /// Since when a payment has been failing.
  pub past_due_since: Option<DateTime<Utc>>,
  /// The billing period: the subscription's, or the calendar month in UTC.
  pub period_start: DateTime<Utc>,
  pub period_end: DateTime<Utc>,
  pub usage: BillingMeter,
  pub agent: AgentMeter,
  /// What the period's invoice would be if it ended now; absent off a
  /// subscription.
  pub projected: Option<ProjectedBill>,
  /// The most usage beyond what the plan includes, browser minutes and
  /// the agent's credit together, may cost a period, in minor units; none
  /// when absent.
  pub spend_limit_minor: Option<i64>,
  /// Set while browser work on public locations is refused.
  pub blocked: Option<BillingBlock>,
  /// The organization has a Stripe customer, so the portal opens.
  pub has_billing_account: bool,
}

fn summary_of(state: &AppState, standing: &Standing) -> BillingSummary {
  let projected = standing.price.as_ref().filter(|_| standing.subscribed).map(|price| {
    let overage_minor = standing.overage_minor();
    let agent_minor = standing.agent_overage_minor();
    ProjectedBill {
      currency: price.currency.clone(),
      base_minor: price.base_minor,
      overage_minor,
      agent_minor,
      total_minor: price.base_minor + overage_minor + agent_minor,
    }
  });
  BillingSummary {
    billing_configured: state.billing.configured(),
    plan: standing.plan,
    source: if standing.assigned {
      PlanSource::Operator
    } else if standing.subscribed {
      PlanSource::Subscription
    } else {
      PlanSource::Default
    },
    status: standing.status.clone().filter(|_| standing.subscribed),
    trial_end: standing.trial_end,
    cancel_at: standing.cancel_at,
    past_due_since: standing.past_due_since,
    period_start: standing.period_start,
    period_end: standing.period_end,
    usage: BillingMeter {
      browser_seconds: standing.used_seconds,
      included_seconds: standing.included_seconds,
    },
    agent: AgentMeter {
      credit_cents: standing.agent.credit_cents,
      spent_micros: standing.agent.spent_micros,
      billed_micros: standing.agent.overage_micros,
      billed: standing.agent_billed(),
    },
    projected,
    spend_limit_minor: standing.spend_limit,
    blocked: standing.blocked.map(|block| BillingBlock {
      reason: block.reason,
      until: block.until,
    }),
    has_billing_account: standing.has_customer,
  }
}

async fn standing_of(state: &AppState, access: &OrgAccess) -> ApiResult<Standing> {
  meter::standing(state, access.org_id)
    .await?
    .ok_or(ApiError::NotFound("organization"))
}

/// Get the billing summary.
///
/// The plan, who decides it, the current period, browser minutes used
/// against those included, what the period would cost so far, the spend
/// limit, and whether browser work on public locations is being refused.
#[utoipa::path(get, path = "/api/v1/orgs/{org}/billing", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = BillingSummary)))]
async fn summary(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<BillingSummary>> {
  let standing = standing_of(&state, &access).await?;
  Ok(Json(summary_of(&state, &standing)))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Redirect {
  /// Where to send the browser.
  pub url: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PlanChoice {
  /// `pro` or `team`.
  pub plan: Plan,
}

fn not_configured() -> ApiError {
  ApiError::NotConfigured("billing is not set up on this server".to_owned())
}

async fn configured(state: &AppState) -> ApiResult<(&Stripe, std::sync::Arc<Catalogue>)> {
  let stripe = state.billing.stripe().ok_or_else(not_configured)?;
  let catalogue = state.billing.catalogue().await.ok_or_else(|| {
    ApiError::Unavailable("billing: the plan prices could not be read from Stripe; try again shortly".to_owned())
  })?;
  Ok((stripe, catalogue))
}

fn price_of(catalogue: &Catalogue, plan: Plan) -> ApiResult<&crate::cloud::billing::catalogue::PlanPrice> {
  catalogue
    .price(plan)
    .ok_or_else(|| ApiError::invalid("plan", format!("the {} plan is not sold on this server", plan.name())))
}

fn operator_decides() -> ApiError {
  ApiError::Conflict("this organization's plan is set by the server's operator".to_owned())
}

/// Start a checkout.
///
/// Starts a Stripe Checkout for the Pro or Team plan: the plan's base
/// price and its metered price for browser minutes. An organization's
/// first subscription starts with a free trial.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/checkout", tag = "organizations", params(("org" = String, Path)),
  request_body = PlanChoice, responses((status = 200, body = Redirect)))]
async fn checkout(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(choice): Json<PlanChoice>,
) -> ApiResult<Json<Redirect>> {
  access.require(OrgAction::BillingManage)?;
  let (stripe, catalogue) = configured(&state).await?;
  let price = price_of(&catalogue, choice.plan)?;
  let org = sqlx::query!(
    "SELECT o.slug, b.assigned_plan, b.billing_plan, b.stripe_customer_id
     FROM organizations o
     LEFT JOIN organization_billing b ON b.org_id = o.id
     WHERE o.id = $1",
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  if org.assigned_plan.is_some() {
    return Err(operator_decides());
  }
  if org.billing_plan.is_some() {
    return Err(ApiError::Conflict(
      "this organization already has a subscription; change its plan instead".to_owned(),
    ));
  }
  let email = match access.actor.user_id() {
    Some(user) => {
      sqlx::query_scalar!(r#"SELECT email::text AS "email!" FROM users WHERE id = $1"#, user)
        .fetch_optional(&state.db)
        .await?
    },
    None => None,
  };
  let back = state.config.link(&format!("/{}/settings/billing", org.slug));
  let mut form = vec![
    ("mode", "subscription".to_owned()),
    ("line_items[0][price]", price.base_price.clone()),
    ("line_items[0][quantity]", "1".to_owned()),
    ("line_items[1][price]", price.usage_price.clone()),
    ("client_reference_id", access.org_id.to_string()),
    ("subscription_data[metadata][org_id]", access.org_id.to_string()),
    ("success_url", format!("{back}?billing=success")),
    ("cancel_url", back),
  ];
  if let Some(agent) = &catalogue.agent {
    form.push(("line_items[2][price]", agent.price.clone()));
  }
  // One trial per organization and per owner: a customer in Stripe on this
  // organization, or on another organization the acting user owns, has
  // already had its trial.
  let user_had_trial = match access.actor.user_id() {
    Some(user) => {
      sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM memberships m JOIN organization_billing b ON b.org_id = m.org_id
             WHERE m.user_id = $1 AND m.role = 'owner' AND b.org_id <> $2 AND b.stripe_customer_id IS NOT NULL
           ) AS "had!""#,
        user,
        access.org_id,
      )
      .fetch_one(&state.db)
      .await?
    },
    None => false,
  };
  let trial = org.stripe_customer_id.is_none() && !user_had_trial && state.billing.trial_days() > 0;
  if trial {
    form.push((
      "subscription_data[trial_period_days]",
      state.billing.trial_days().to_string(),
    ));
  }
  match (org.stripe_customer_id, email) {
    (Some(customer), _) => form.push(("customer", customer)),
    (None, Some(email)) => form.push(("customer_email", email)),
    (None, None) => {},
  }
  let idempotency_key = format!("checkout-{}-{}", access.org_id.simple(), Uuid::new_v4().simple());
  let session = stripe.post("checkout/sessions", &form, Some(&idempotency_key)).await?;
  let url = session["url"]
    .as_str()
    .ok_or_else(|| ApiError::Unavailable("billing: no checkout URL".to_owned()))?;
  audit::record(
    &state.db,
    &access,
    "billing.checkout_started",
    &org.slug,
    json!({ "plan": choice.plan, "trial": trial, "session": session["id"] }),
  )
  .await?;
  Ok(Json(Redirect { url: url.to_owned() }))
}

/// The organization's subscription as Stripe has it now.
async fn current(state: &AppState, access: &OrgAccess) -> ApiResult<(String, Snapshot)> {
  let (stripe, catalogue) = configured(state).await?;
  let org = sqlx::query!(
    "SELECT o.slug, b.assigned_plan, b.stripe_subscription_id
     FROM organizations o
     LEFT JOIN organization_billing b ON b.org_id = o.id
     WHERE o.id = $1",
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  if org.assigned_plan.is_some() {
    return Err(operator_decides());
  }
  let id = org
    .stripe_subscription_id
    .ok_or_else(|| ApiError::Conflict("this organization has no subscription".to_owned()))?;
  let subscription = stripe.get(&format!("subscriptions/{id}")).await?;
  let snapshot = subscription::snapshot(&subscription, &catalogue)
    .ok_or_else(|| ApiError::Unavailable("billing: Stripe's subscription could not be read".to_owned()))?;
  Ok((org.slug, snapshot))
}

/// Changes the subscription in Stripe, stores what Stripe answers, and
/// returns the summary that results.
async fn update(
  state: &AppState,
  access: &OrgAccess,
  slug: &str,
  subscription: &str,
  form: &[(&str, String)],
  action: &str,
  detail: Value,
) -> ApiResult<Json<BillingSummary>> {
  let (stripe, catalogue) = configured(state).await?;
  let idempotency_key = format!("{action}-{subscription}-{}", Uuid::new_v4().simple());
  let updated = stripe
    .post(&format!("subscriptions/{subscription}"), form, Some(&idempotency_key))
    .await?;
  let snapshot = subscription::snapshot(&updated, &catalogue)
    .ok_or_else(|| ApiError::Unavailable("billing: Stripe's subscription could not be read".to_owned()))?;
  audit::record(&state.db, access, action, slug, detail).await?;
  subscription::apply(state, access.org_id, &snapshot, action).await?;
  let standing = standing_of(state, access).await?;
  Ok(Json(summary_of(state, &standing)))
}

/// Change the plan.
///
/// Moves the subscription between Pro and Team at once. Stripe prorates
/// the base price and rates browser minutes used before the change at the
/// plan they were used under. Checks, members and sessions over the new
/// plan's limits keep running until they are next edited.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/plan", tag = "organizations", params(("org" = String, Path)),
  request_body = PlanChoice, responses((status = 200, body = BillingSummary)))]
async fn change_plan(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(choice): Json<PlanChoice>,
) -> ApiResult<Json<BillingSummary>> {
  access.require(OrgAction::BillingManage)?;
  let (_, catalogue) = configured(&state).await?;
  let to = price_of(&catalogue, choice.plan)?;
  let (slug, snapshot) = current(&state, &access).await?;
  let from = snapshot
    .plan
    .and_then(|plan| catalogue.price(plan))
    .ok_or_else(|| ApiError::Conflict("the subscription is for no plan this server sells".to_owned()))?;
  if from.plan == to.plan {
    return Err(ApiError::Conflict(format!(
      "this organization is already on the {} plan",
      to.plan.name()
    )));
  }
  let item = |price: &str| {
    snapshot
      .items
      .iter()
      .find(|(_, of)| of == price)
      .map(|(id, _)| id.clone())
      .ok_or_else(|| ApiError::Conflict("the subscription lacks one of its plan's prices".to_owned()))
  };
  let mut form = vec![
    ("items[0][id]", item(&from.base_price)?),
    ("items[0][price]", to.base_price.clone()),
    ("items[1][id]", item(&from.usage_price)?),
    ("items[1][price]", to.usage_price.clone()),
    ("proration_behavior", "create_prorations".to_owned()),
  ];
  // A subscription from before the agent's price was set up takes it on
  // with its next plan change.
  if let Some(agent) = catalogue.agent.as_ref().filter(|_| !snapshot.agent_metered) {
    form.push(("items[2][price]", agent.price.clone()));
  }
  update(
    &state,
    &access,
    &slug,
    &snapshot.id,
    &form,
    "billing.plan_changed",
    json!({ "from": from.plan, "to": to.plan }),
  )
  .await
}

/// Cancel the subscription.
///
/// Ends the subscription when the current period does; until then the
/// plan stays, and the organization then moves to the Free plan.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/cancel", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = BillingSummary)))]
async fn cancel(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<BillingSummary>> {
  access.require(OrgAction::BillingManage)?;
  let (slug, snapshot) = current(&state, &access).await?;
  update(
    &state,
    &access,
    &slug,
    &snapshot.id,
    &[("cancel_at_period_end", "true".to_owned())],
    "billing.cancel_scheduled",
    json!({ "plan": snapshot.plan, "at": snapshot.period_end }),
  )
  .await
}

/// Keep the subscription.
///
/// Undoes a cancellation that has not taken effect yet.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/resume", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = BillingSummary)))]
async fn resume(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<BillingSummary>> {
  access.require(OrgAction::BillingManage)?;
  let (slug, snapshot) = current(&state, &access).await?;
  update(
    &state,
    &access,
    &slug,
    &snapshot.id,
    &[("cancel_at_period_end", "false".to_owned())],
    "billing.resumed",
    json!({ "plan": snapshot.plan }),
  )
  .await
}

/// End the trial now.
///
/// Starts the paid subscription at once, so usage beyond the included
/// browser minutes is billed rather than refused.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/end-trial", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = BillingSummary)))]
async fn end_trial(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<BillingSummary>> {
  access.require(OrgAction::BillingManage)?;
  let (slug, snapshot) = current(&state, &access).await?;
  if snapshot.status != "trialing" {
    return Err(ApiError::Conflict("the subscription is not on trial".to_owned()));
  }
  update(
    &state,
    &access,
    &slug,
    &snapshot.id,
    &[("trial_end", "now".to_owned())],
    "billing.trial_ended",
    json!({ "plan": snapshot.plan }),
  )
  .await
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpendLimit {
  /// The most usage beyond the included minutes may cost in one period,
  /// in the price's minor units; null for no limit.
  pub limit_minor: Option<i64>,
}

/// Set the spend limit.
///
/// When usage beyond the included browser minutes would cost this much in
/// a period, browser work on public locations is refused until the period
/// ends or the limit is raised.
#[utoipa::path(put, path = "/api/v1/orgs/{org}/billing/spend-limit", tag = "organizations",
  params(("org" = String, Path)), request_body = SpendLimit, responses((status = 200, body = BillingSummary)))]
async fn set_spend_limit(
  State(state): State<AppState>,
  access: OrgAccess,
  Json(input): Json<SpendLimit>,
) -> ApiResult<Json<BillingSummary>> {
  access.require(OrgAction::BillingManage)?;
  if input
    .limit_minor
    .is_some_and(|limit| !(0..=100_000_000).contains(&limit))
  {
    return Err(ApiError::invalid("limitMinor", "a limit is zero or more"));
  }
  if !state.billing.configured() {
    return Err(not_configured());
  }
  let mut tx = state.db.begin().await?;
  let slug = sqlx::query_scalar!("SELECT slug FROM organizations WHERE id = $1 FOR UPDATE", access.org_id)
    .fetch_one(&mut *tx)
    .await?;
  let previous = sqlx::query_scalar!(
    "SELECT spend_limit_cents FROM organization_billing WHERE org_id = $1 FOR UPDATE",
    access.org_id,
  )
  .fetch_optional(&mut *tx)
  .await?
  .flatten();
  sqlx::query!(
    "INSERT INTO organization_billing (org_id, spend_limit_cents)
     VALUES ($1, $2)
     ON CONFLICT (org_id) DO UPDATE SET spend_limit_cents = EXCLUDED.spend_limit_cents",
    access.org_id,
    input.limit_minor,
  )
  .execute(&mut *tx)
  .await?;
  audit::record(
    &mut *tx,
    &access,
    "billing.spend_limit_set",
    &slug,
    json!({ "from": previous, "to": input.limit_minor }),
  )
  .await?;
  events::publish(&mut *tx, access.org_id, None, EventKind::BillingUpdated, json!({})).await?;
  tx.commit().await?;
  meter::recompute(&state, access.org_id).await?;
  let standing = standing_of(&state, &access).await?;
  Ok(Json(summary_of(&state, &standing)))
}

/// Open the billing portal.
///
/// Opens the Stripe Customer Portal: invoices, the payment method and the
/// billing address.
#[utoipa::path(post, path = "/api/v1/orgs/{org}/billing/portal", tag = "organizations", params(("org" = String, Path)),
  responses((status = 200, body = Redirect)))]
async fn portal(State(state): State<AppState>, access: OrgAccess) -> ApiResult<Json<Redirect>> {
  access.require(OrgAction::BillingManage)?;
  let stripe = state.billing.stripe().ok_or_else(not_configured)?;
  let org = sqlx::query!(
    "SELECT o.slug, b.stripe_customer_id
     FROM organizations o
     LEFT JOIN organization_billing b ON b.org_id = o.id
     WHERE o.id = $1",
    access.org_id
  )
  .fetch_one(&state.db)
  .await?;
  let customer = org
    .stripe_customer_id
    .ok_or_else(|| ApiError::Conflict("this organization has no billing account yet".to_owned()))?;
  let session = stripe
    .post(
      "billing_portal/sessions",
      &[
        ("customer", customer),
        (
          "return_url",
          state.config.link(&format!("/{}/settings/billing", org.slug)),
        ),
      ],
      None,
    )
    .await?;
  let url = session["url"]
    .as_str()
    .ok_or_else(|| ApiError::Unavailable("billing: no portal URL".to_owned()))?;
  audit::record(&state.db, &access, "billing.portal_opened", &org.slug, json!({})).await?;
  Ok(Json(Redirect { url: url.to_owned() }))
}

/// Checks `Stripe-Signature: t=...,v1=...` over `t.payload`.
#[must_use]
pub fn verify(secret: &str, header: &str, payload: &[u8], now: i64) -> bool {
  let mut timestamp = None;
  let mut signatures = Vec::new();
  for part in header.split(',') {
    match part.split_once('=') {
      Some(("t", value)) => timestamp = value.parse::<i64>().ok(),
      Some(("v1", value)) => signatures.extend(hex::decode(value).ok()),
      _ => {},
    }
  }
  let Some(timestamp) = timestamp else { return false };
  if (now - timestamp).abs() > TOLERANCE_SECONDS {
    return false;
  }
  signatures.iter().any(|signature| {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
      return false;
    };
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(payload);
    mac.verify_slice(signature).is_ok()
  })
}

#[derive(Deserialize)]
struct StripeEvent {
  #[serde(rename = "type")]
  kind: String,
  data: StripeData,
}

#[derive(Deserialize)]
struct StripeData {
  object: Value,
}

/// The subscription an event is about: the object itself, or the one a
/// Checkout session or an invoice names.
fn subscription_of<'a>(kind: &str, object: &'a Value) -> Option<&'a str> {
  if kind.starts_with("customer.subscription.") {
    object["id"].as_str()
  } else if kind == "checkout.session.completed" {
    object["subscription"].as_str()
  } else if kind.starts_with("invoice.") {
    object["parent"]["subscription_details"]["subscription"]
      .as_str()
      .or_else(|| object["subscription"].as_str())
  } else {
    None
  }
}

/// Receive a billing event.
///
/// Stripe's events. Unauthenticated; the signature is the authentication.
/// An event about a subscription, its checkout or one of its invoices makes
/// the server read the subscription from Stripe and store its state, so
/// the order events arrive in does not matter.
#[utoipa::path(post, path = "/api/v1/billing/webhook", tag = "organizations",
  request_body(content = String, content_type = "application/json", description = "A Stripe event"),
  responses((status = 204)))]
async fn webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<StatusCode> {
  let secret = state.billing.webhook_secret().ok_or_else(not_configured)?;
  let signature = headers
    .get("stripe-signature")
    .and_then(|v| v.to_str().ok())
    .unwrap_or("");
  if !verify(secret, signature, &body, Utc::now().timestamp()) {
    return Err(ApiError::BadRequest("bad signature".to_owned()));
  }
  let event: StripeEvent = serde_json::from_slice(&body).map_err(|e| ApiError::BadRequest(e.to_string()))?;
  let Some(subscription) = subscription_of(&event.kind, &event.data.object) else {
    return Ok(StatusCode::NO_CONTENT);
  };
  subscription::sync(&state, subscription, &event.kind).await?;
  if event.kind == "customer.subscription.trial_will_end" {
    let org = sqlx::query_scalar!(
      "SELECT org_id FROM organization_billing WHERE stripe_subscription_id = $1",
      subscription
    )
    .fetch_optional(&state.db)
    .await?;
    if let Some(org) = org {
      meter::notify(&state, org, Notice::TrialEnding).await?;
    }
  }
  Ok(StatusCode::NO_CONTENT)
}

fn staff(auth: &Auth) -> ApiResult<Uuid> {
  match auth.0 {
    Actor::User {
      user_id,
      is_staff: true,
      ..
    } => Ok(user_id),
    _ => Err(ApiError::Forbidden("staff only")),
  }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PlanInput {
  /// The plan to assign, whatever a subscription says; `free` assigns
  /// none, so the plan follows the organization's subscription again.
  pub plan: Plan,
}

/// Set an organization's plan.
#[utoipa::path(put, path = "/api/v1/admin/organizations/{id}/plan", tag = "organizations",
  params(("id" = Uuid, Path)), request_body = PlanInput, responses((status = 204)))]
async fn set_plan(
  State(state): State<AppState>,
  auth: Auth,
  client: Client,
  Path(id): Path<Uuid>,
  Json(input): Json<PlanInput>,
) -> ApiResult<StatusCode> {
  let actor = staff(&auth)?;
  let assigned = (input.plan != Plan::Free).then(|| input.plan.as_str());
  let mut tx = state.db.begin().await?;
  let exists = sqlx::query_scalar!("SELECT id FROM organizations WHERE id = $1 FOR UPDATE", id)
    .fetch_optional(&mut *tx)
    .await?;
  if exists.is_none() {
    return Err(ApiError::NotFound("organization"));
  }
  let previous = sqlx::query_scalar!("SELECT plan FROM organization_billing WHERE org_id = $1 FOR UPDATE", id)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_else(|| "free".to_owned());
  let plan = sqlx::query_scalar!(
    "INSERT INTO organization_billing (org_id, assigned_plan)
     VALUES ($1, $2)
     ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan
     RETURNING plan",
    id,
    assigned,
  )
  .fetch_one(&mut *tx)
  .await?;
  audit::write(
    &mut *tx,
    audit::Scope::Org(id),
    crate::api::auth::person(actor, "session", &client),
    "billing.changed",
    &plan,
    json!({ "from": previous, "assigned": assigned, "by": "staff" }),
  )
  .await?;
  events::publish(&mut *tx, id, None, EventKind::BillingUpdated, json!({ "plan": plan })).await?;
  tx.commit().await?;
  meter::recompute(&state, id).await?;
  Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Requeued {
  /// Reports set pending again.
  pub reports: i64,
}

/// Send refused usage reports again.
///
/// Sets every usage report Stripe refused pending again, once what it
/// named (a deleted customer, an inactive meter) is fixed, and every
/// cancellation of a deleted organization's subscription it refused.
#[utoipa::path(post, path = "/api/v1/admin/billing/reports/retry", tag = "organizations",
  responses((status = 200, body = Requeued)))]
async fn retry_reports(State(state): State<AppState>, auth: Auth) -> ApiResult<Json<Requeued>> {
  staff(&auth)?;
  let reports = sqlx::query!(
    "UPDATE billing_usage_reports SET status = 'pending', next_attempt_at = now(), attempts = 0
     WHERE status = 'rejected'"
  )
  .execute(&state.db)
  .await?
  .rows_affected();
  sqlx::query!(
    "UPDATE billing_cancellations SET status = 'pending', next_attempt_at = now(), attempts = 0
     WHERE status = 'rejected'"
  )
  .execute(&state.db)
  .await?;
  Ok(Json(Requeued {
    reports: i64::try_from(reports).unwrap_or(i64::MAX),
  }))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sign(secret: &str, timestamp: i64, payload: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{timestamp}.").as_bytes());
    mac.update(payload);
    format!("t={timestamp},v1={}", hex::encode(mac.finalize().into_bytes()))
  }

  #[test]
  fn verifies_stripe_signatures() {
    let header = sign("whsec_test", 1_700_000_000, b"{}");
    assert!(verify("whsec_test", &header, b"{}", 1_700_000_010));
    assert!(!verify("whsec_other", &header, b"{}", 1_700_000_010));
    assert!(!verify("whsec_test", &header, b"{ }", 1_700_000_010));
    assert!(
      !verify("whsec_test", &header, b"{}", 1_700_000_000 + 3_600),
      "replays are refused"
    );
  }

  #[test]
  fn events_name_their_subscription() {
    let subscription = json!({ "id": "sub_1" });
    assert_eq!(
      subscription_of("customer.subscription.updated", &subscription),
      Some("sub_1")
    );
    let session = json!({ "id": "cs_1", "subscription": "sub_2" });
    assert_eq!(subscription_of("checkout.session.completed", &session), Some("sub_2"));
    let invoice = json!({ "id": "in_1", "parent": { "subscription_details": { "subscription": "sub_3" } } });
    assert_eq!(subscription_of("invoice.payment_failed", &invoice), Some("sub_3"));
    let older = json!({ "id": "in_1", "subscription": "sub_4" });
    assert_eq!(subscription_of("invoice.paid", &older), Some("sub_4"));
    assert_eq!(subscription_of("customer.created", &json!({ "id": "cus_1" })), None);
  }
}
