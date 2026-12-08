---
summary: Plans, browser minutes, the agent's credit, the trial, the spend limit and what a change of plan does.
---

Settings, Billing shows the organization's plan, the current period, the
browser minutes used against those the plan includes, what the period's
invoice would be so far, and every plan side by side. Owners buy, change
and cancel there; everyone else reads it. The same summary is
`GET /api/v1/orgs/{org}/billing`, and the plans with their limits and
prices are `GET /api/v1/public/plans`, which needs no credentials.

Self-hosted servers run unrestricted under **FSL-1.1-ALv2** with no plan
limits or browser-minute metering (`FERRICHECK_EDITION=self-hosted` by
default). Hosted cloud deployments enable commercial plans with
`FERRICHECK_EDITION=cloud`. On a server with plans enabled and no payments
configured, the page shows the operator-assigned plan and its limits, and
browser time is not metered there.

## Plans

- **Free** is where every organization starts. It has no price and no card.
- **Pro** and **Team** are bought with a card through Stripe Checkout. Each
  has a monthly price that includes a number of browser minutes and agent
  credit, and a price for each minute and each dollar of the agent's model
  cost after them.
- **Enterprise** is arranged with the operator, who assigns it.

The pricing page and the comparison on the billing page are generated from
the catalogue the server enforces, with prices read from Stripe.

## Running at once

At each of ferricheck's locations each plan runs this many jobs at once,
with browser jobs (browser checks, their tests and suite units) counted
apart. Work past it waits its turn and starts as the
organization's own jobs finish, so another organization's checks start on
time whatever a large suite asks for.

- **Free**: 10 jobs, 2 of them in a browser.
- **Pro**: 50 jobs, 10 in a browser.
- **Team**: 200 jobs, 50 in a browser.
- **Enterprise**: 2,000 jobs, 500 in a browser.

Browser sessions count against the plan's sessions at once instead. A
[private location](/docs/monitor/private-locations) runs as much at once as
its runners hold.

## Browser minutes

A browser minute is a minute a browser runs for you on one of ferricheck's
locations. It is counted to the second from when a runner starts a job to
when the job ends, for the work that holds a browser:

- browser, performance, accessibility, audit, heap and WebMCP checks;
- the units of a test suite;
- browser sessions, for as long as they are open.

HTTP, multistep, TCP, DNS, SSL, heartbeat, MCP and LLM checks are part of
every plan and never metered. Work on a [private location](/docs/monitor/private-locations)
is never metered either, browsers included. When a runner is lost and a
job is handed out again, only the delivery that ran it counts, and work
the platform lost or could not run counts for nothing.

The meter on the billing page and under Usage is what the invoice will
carry: each hour's browser time is reported to Stripe once, after the hour
closes, and the page shows what was reported for the period plus what is
waiting for its hour to close. An hour belongs to the billing period it
ends in.

## When the minutes run out

- **Free** has a fixed number of browser minutes each calendar month (UTC).
  Once they are used, starting a browser check, suite or session on
  ferricheck's locations answers `402` with the code
  `browser_allowance_reached`, and scheduled browser checks there skip
  their turns, until the next month. Every other check keeps running and
  alerting. Upgrading lifts it at once.
- **A trial** has the plan's included minutes and bills nothing: none of
  its usage is reported to Stripe, and billing begins with the first hour
  that starts after the trial is over, whether it ran out or was ended
  early. Once the minutes
  are used, the same work waits until the trial ends; End trial now on the
  billing page starts the subscription, after which further minutes are
  billed.
- **Pro and Team** keep running: minutes beyond the included ones are
  billed at the plan's per-minute price on the period's invoice.

Browsers on ferricheck's locations also wait until one of the
organization's owners has confirmed their email address.

## The agent's credit

Every plan includes a credit for the [agent](/docs/monitor/agent)'s model
cost each billing period, at Anthropic's list prices: $1 on Free, $10 on
Pro, $50 on Team, $500 on Enterprise. Settings, Billing shows what has been
used of it.

- **Free**, **a trial** and a plan an operator assigned stop at the credit:
  a run that reaches it stops and says so, and new runs are refused with
  the code `agent_credit_spent` until the next period.
- **Pro and Team** carry on past it, and each dollar of model cost after
  the credit is billed at the agent's price on the period's invoice
  ($1.30 on ferricheck's own service).

An organization that brings its own AI provider key in **Settings → AI**
(Anthropic, OpenAI-compatible endpoints such as Ollama, vLLM, OpenRouter or
LiteLLM, or Amazon Bedrock) calls the model with it: its provider bills it
directly, and neither the agent nor failure explanations count against the
plan. The key is stored encrypted, never shown again, and storing or removing
it is in the audit log.

## Spend limit

An owner can set the most that minutes beyond the included ones and the
agent beyond its credit may cost together in one billing period (Settings,
Billing, Spend limit; none by default). When usage reaches it, browser work
on ferricheck's locations is refused with the code `spend_limit_reached`,
and the agent stops, until the period ends or the limit is raised or
removed. A limit of 0 stops at the included minutes and the credit.

## Emails

The organization's owners with a confirmed address are emailed once a
period when usage passes 80% and 100% of the included minutes, when a
refusal starts, when a payment fails, and before a trial ends.

## The trial

An organization's first subscription starts with a trial (14 days unless
the operator set otherwise). Checkout takes a card to start it; the first
invoice is drawn up when the trial ends. Cancelling before then charges
nothing.

## Changing and cancelling

- **Between Pro and Team**, the change takes effect at once. Stripe
  prorates the monthly price for the rest of the period, and minutes
  already used are billed at the plan they were used on.
- **Cancelling** keeps the plan until the current period ends; the
  organization then moves to Free. Keep subscription undoes it before then.
- **A failed payment** leaves the plan as it is while Stripe retries the
  charge. If every retry fails and Stripe ends the subscription, the
  organization moves to Free.

- **Deleting the organization** cancels its subscription at once. Browser
  minutes up to the last full hour before the deletion are reported first,
  Stripe then draws up the final invoice, and nothing is charged after it.
  Deletion cannot be undone; a new organization starts on Free.

A plan's limits are checked when a check is created or edited. After a move
to a smaller plan, checks, members and sessions above its limits keep
running until they are next edited.

Invoices, receipts and the payment method are in Stripe's billing portal
(Invoices and payment method on the billing page). Every billing action is
in the [audit log](/docs/administer/audit-log) as `billing.*`.
