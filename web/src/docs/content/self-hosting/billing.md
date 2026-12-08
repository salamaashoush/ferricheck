---
summary: Selling plans through Stripe, step by step: the meters, the products and prices, the webhook and the settings.
---

Commercial plan tiers and Stripe billing are off by default: every
self-hosted install runs unrestricted with no paywalls, quotas, or browser
minute metering. `FERRICHECK_PLANS_ENABLED` auto-detects from
`STRIPE_SECRET_KEY`: leaving Stripe unset keeps plans disabled for
self-hosting, while setting `STRIPE_SECRET_KEY` (on a binary built with the
`cloud` feature, included in the default `CARGO_FEATURES=otel,cloud` image)
automatically enables commercial plans with zero extra configuration. You can
also override the auto-detection explicitly with `FERRICHECK_PLANS_ENABLED=off`
or `on`, or build a stripped self-hosted-only binary with
`--build-arg CARGO_FEATURES=otel` to omit the `cloud` feature altogether.

This page turns Stripe billing on for a hosted deployment. Do it in a Stripe
sandbox first; every step is the same in live mode.

What is written where:

- **In ferricheck's code**: which plans exist and each plan's limits, the
  Free plan's monthly browser minutes, and each plan's agent credit.
- **In Stripe**: what Pro and Team cost, how many browser minutes each
  includes and what a minute after them costs, and what the agent's model
  cost past its credit costs. ferricheck reads the prices
  from Stripe every ten minutes and shows what it read, so the pricing
  page and the invoice cannot disagree.

## 1. Create the meter

Billing, Meters, Create meter:

- **Meter name**: Browser minutes
- **Event name**: `browser_minutes` (any name; ferricheck reads it from
  the meter)
- **Aggregation method**: Sum
- Leave the payload keys at their defaults (`stripe_customer_id`, `value`)
  and the ingestion at Raw.

Each event ferricheck sends is one organization's browser minutes for one
hour, as a decimal.

Then a second meter, for the agent:

- **Meter name**: Agent model cost
- **Event name**: `agent_cents` (any name other than the first meter's)
- **Aggregation method**: Sum, with the same payload keys.

Each event on it is one organization's model cost past its plan's agent
credit for one hour, in US cents to four decimal places, at Anthropic's
list prices.

## 2. Create the products and prices

For each of Pro and Team, create one product with two recurring monthly
prices in the same currency.

**The base price** (the plan itself): Recurring, Flat rate, monthly.
Suggested: Pro 29 USD, Team 99 USD.

**The usage price** (browser minutes): Recurring, Usage-based, Per tier,
Graduated, monthly, on the meter from step 1, with exactly two tiers:

| Tier | First unit               | Last unit        | Per unit       | Flat fee |
| ---- | ------------------------ | ---------------- | -------------- | -------- |
| 1    | 0                        | included minutes | 0              | 0        |
| 2    | the included minutes + 1 | ∞                | price a minute | 0        |

Suggested: Pro includes 2,000 minutes, then 0.0025 USD a minute; Team
includes 10,000, then 0.002 USD a minute. The Dashboard takes the
per-unit amount in the currency's main unit (0.0025); the API's
`unit_amount_decimal` is in its minor unit (0.25 cents).

With the API instead of the Dashboard:

```sh
stripe prices create --product prod_... --currency usd \
  -d "recurring[interval]=month" -d "recurring[usage_type]=metered" \
  -d "recurring[meter]=mtr_..." -d billing_scheme=tiered -d tiers_mode=graduated \
  -d "tiers[0][up_to]=2000" -d "tiers[0][unit_amount_decimal]=0" \
  -d "tiers[1][up_to]=inf" -d "tiers[1][unit_amount_decimal]=0.25"
```

**The agent's price**, one for both plans, on a product of its own (Agent
usage): Recurring, Usage-based, Per unit, monthly, in the plans' currency,
on the agent's meter. Each unit is a cent of model cost. Suggested: 0.013
USD a unit (`unit_amount_decimal=1.3`), which bills a dollar of model cost
past the credit at 1.30 USD.

```sh
stripe prices create --product prod_... --currency usd \
  -d "recurring[interval]=month" -d "recurring[usage_type]=metered" \
  -d "recurring[meter]=mtr_..." -d billing_scheme=per_unit -d unit_amount_decimal=1.3
```

Without it the agent stops at each plan's credit, on every plan.

ferricheck refuses a price of any other shape and says which and why in
its log (`the plan prices could not be read from Stripe`); until the
prices read, the server behaves as if billing were off.

To change a price later, create a new price, set it in ferricheck's
settings and archive the old one. Existing subscriptions stay on the price
they were bought at until they are moved in Stripe; ferricheck recognizes a
subscription's plan by its base price, so keep the old base price set in
ferricheck until no subscription uses it, or move the subscriptions first.

## 3. Add the webhook

Developers, Webhooks, Add destination, at
`{public URL}/api/v1/billing/webhook`, with these events:

- `checkout.session.completed`
- `customer.subscription.created`
- `customer.subscription.updated`
- `customer.subscription.deleted`
- `customer.subscription.paused`
- `customer.subscription.resumed`
- `customer.subscription.trial_will_end`
- `invoice.paid`
- `invoice.payment_failed`

Copy its signing secret (`whsec_...`). ferricheck checks the signature of
every event, then reads the subscription the event names from Stripe and
stores what Stripe holds, so events that arrive late or out of order end
at the same state. It answers `503` only when Stripe cannot be reached,
and Stripe sends the event again.

## 4. Settings in Stripe

- **Billing, Invoices, Invoice finalization grace period**: add a rule for
  invoices that have a metered price and come from a subscription cycle,
  with a delay of 24 hours. The default is one hour. ferricheck reports an
  hour's usage five minutes after the hour ends, so the default is enough
  when everything is up; the rule is what lets usage reach the invoice
  after an outage of the control plane or of Stripe.
- **Billing, Revenue recovery, Retries**: choose what happens when every
  retry of a failed payment has failed. "Cancel the subscription" moves the
  organization to Free then; "mark as unpaid" does the same. "Leave
  past-due" keeps the plan indefinitely.
- **Billing, Customer portal**: turn on invoice history and updating the
  payment method. Leave "switch plans" and "cancel subscriptions" off:
  both are done from ferricheck's billing page, which also swaps the usage
  price and applies the plan's limits.
- **Billing, Subscriptions and emails**: turn on the emails Stripe should
  send (upcoming renewal, failed payment, trial ending). ferricheck sends
  its own for usage thresholds, refusals, a failed payment and a trial
  about to end.

## 5. Configure ferricheck

| Variable                   | Value                                                            |
| -------------------------- | ---------------------------------------------------------------- |
| `STRIPE_SECRET_KEY`        | A secret or restricted key (below)                               |
| `STRIPE_WEBHOOK_SECRET`    | The webhook's signing secret                                     |
| `STRIPE_PRO_PRICE`         | Pro's base price, `price_...`                                    |
| `STRIPE_PRO_USAGE_PRICE`   | Pro's usage price                                                |
| `STRIPE_TEAM_PRICE`        | Team's base price                                                |
| `STRIPE_TEAM_USAGE_PRICE`  | Team's usage price                                               |
| `STRIPE_AGENT_PRICE`       | The agent's price, on its own meter; optional                    |
| `STRIPE_TRIAL_DAYS`        | Days a first subscription is free; 14 by default, 0 for no trial |
| `FERRICHECK_SALES_CONTACT` | Where "Talk to us" on Enterprise leads: an address or a URL      |

Billing is on once the key, the webhook secret and both prices of at least
one plan are set; a plan without its two prices is listed and cannot be
bought. Set them on every replica.

Checkout adds the agent's price to every new subscription. A subscription
from before it was set takes it on with its next change of plan; until
then that organization's agent stops at its credit, as on Free.

With a restricted key, these are the calls ferricheck makes: it reads
Prices, Billing Meters and Subscriptions, creates Checkout Sessions,
Customer Portal sessions and Billing Meter Events, reads Billing Meter
Event Summaries, and updates and cancels Subscriptions.

ferricheck calls Stripe under API version `2025-09-30.clover` whatever the
account's default is. Subscriptions it creates through Checkout bill in
Stripe's flexible mode, which rates minutes used before a change of plan
at the plan they were used on.

## 6. Check it

1. `curl {public URL}/api/v1/public/plans` lists Pro and Team with the
   prices, included minutes and per-minute price from Stripe, and
   `"billing": true`. The pricing page (`/pricing`, on a server with
   `FERRICHECK_SITE=true`) shows the same.
2. In an organization, Settings, Billing, start a trial of Pro with a
   [test card](https://docs.stripe.com/testing). Back on the billing page
   the plan reads Pro, Trial.
3. Run a browser check on a public location. Within a minute its time
   shows under Browser minutes; five minutes after the hour ends, the
   meter in Stripe (Billing, Meters, the meter, the customer) shows the
   same minutes.

## What is reported, and when

- For the agent, the part of each model call's cost that fell past the
  plan's credit, only for subscriptions that carry the agent's price and
  are past their trial: a trial and every other plan stop at the credit,
  so nothing past it is ever spent there. An organization with its own AI
  provider key configured in **Settings → AI** (Anthropic, OpenAI-compatible
  such as Ollama, vLLM, OpenRouter or LiteLLM, or Amazon Bedrock) is never
  metered. It goes in its own event, one per
  organization and hour, with its own identifier, by the same loop and
  with the same guarantees as browser time below. The spend limit an
  owner sets covers both.
- Only browser time on public locations, only for organizations with a
  Stripe subscription, and only hours wholly inside it and after its
  trial. The hour in which a subscription starts or ends, everything used
  during a trial and the hour the trial ends in, time on the Free plan,
  time on a plan an operator assigned and time on private locations are
  never reported.
- One event per organization and hour, sent once the hour has closed, with the hour's last second as its timestamp and an identifier made of the
  organization and the hour. Only a 2xx answer counts as delivered. Stripe
  keeps identifiers unique for at least 24 hours, so an event sent again
  after its answer was lost does not count twice; what Stripe answers to
  such an event is not documented, so ferricheck does not interpret it.
  Before it sends a report a second time it reads Stripe's summary of that
  customer's hour (`/v1/billing/meters/{id}/event_summaries`), and a
  report whose minutes are already there is delivered without another
  send. A report Stripe keeps refusing while its summary stays empty is
  marked refused after about six hours of attempts.
- A send that fails is retried with a backoff from 30 seconds to an hour
  until Stripe takes it. Stripe accepts an event up to 35 days after its
  timestamp, and adds it to an invoice only until the invoice is finalized,
  which is what the grace period in step 4 extends.
- Every replica sends, one request at a time for each customer. When
  Stripe answers 429, all replicas halve their rate and wait as long as
  its `Retry-After` says before the next request.

## When an organization is deleted

Its subscription is cancelled in Stripe at once, by the same loop that
sends reports, so a Stripe outage delays the cancellation rather than
losing it. In the transaction that deletes the organization, its browser
time up to the last full hour and its agent's cost past the credit up to
then are queued as reports and the subscription
is queued for cancelling; the organization stops being a subscriber there
and then. The cancellation waits until that report has gone (six hours at
most), then cancels with `invoice_now`, so the final invoice Stripe draws
up carries the usage. Reports and the cancellation outlive the
organization's own rows, which are purged within the hour. A subscription
Stripe no longer has counts as cancelled; one it refuses to cancel stays,
marked, and alerts the operator.

## Watching it

`ferricheck_billing_reports{state="pending"}` and
`ferricheck_billing_reports_oldest_seconds` say how many hours, of either
meter, wait to be
sent and how long the oldest has waited;
`ferricheck_billing_reports{state="rejected"}` counts reports Stripe
refused outright (a deleted customer, a deactivated meter), which stay in
the database with Stripe's message. The operator organization is alerted
when a report has waited 30 minutes, and at once (critical) when one was
refused ([Watching ferricheck itself](/docs/self-hosting/monitoring-ferricheck)).
`ferricheck_billing_cancellations{state}` counts the subscriptions of
deleted organizations still to cancel, and those Stripe refused to (a
critical alert: that customer is still charged). After fixing what Stripe
named, staff send refused reports and cancellations again with
`POST /api/v1/admin/billing/reports/retry`.

Stripe validates an event again after accepting it, and reports what it
then finds invalid as `v1.billing.meter.error_report_triggered` events
rather than in its answer. ferricheck does not read those: subscribe a
destination to them in Stripe, or look at the meter's page there.

## Assigning a plan by hand

The Admin page (staff only) or `PUT /api/v1/admin/organizations/{id}/plan`
assigns an organization a plan whatever its subscription says: Enterprise,
or Pro or Team for an organization that is not charged. An assigned plan is
not metered and nothing about it is reported to Stripe. Assigning Free
removes the assignment, and the plan follows the subscription again. A
subscription the organization still has keeps being charged by Stripe
until it is cancelled there.
