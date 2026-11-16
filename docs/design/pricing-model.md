# Pricing model

What each plan costs ferricheck to serve and what it brings in, from the
prices of what it runs on, the model's list prices and Stripe's fees. The
plans' limits are `crates/ferricheck-server/src/plans.rs`; the prices are
Stripe's (`web/src/docs/content/self-hosting/billing.md` suggests them, and the fakes in
`web/scripts/fake-stripe.ts` and `crates/ferricheck-server/tests/billing.rs`
carry them). Every figure below can be recomputed from the inputs named
with it. Currency: euros converted at 1.10 USD.

## Inputs

**Servers** (Hetzner, November 2026, excluding VAT; `hetzner.md` and
`regions.md` under `web/src/docs/content/self-hosting/`):

- Control plane: a CAX21, €10.99 a month. Object Storage €6.49, a Storage
  Box BX11 €3.20, the offsite B2 bucket about $6.95. Fixed: about $36.84 a
  month with one European runner.
- A runner with two browser slots: Europe CAX11 €6.49, US CPX21 €32.49,
  Singapore CPX22 €26.99.

**The model** (`crates/ferricheck-server/src/ai/pricing.rs`, per million
tokens): Sonnet 5.5 $2 in, $10 out, $0.10 cached read; Haiku 5.5 $0.10 in,
$0.50 out.

**Stripe** ([stripe.com/pricing](https://stripe.com/pricing), read
2026-11-16): cards 2.9% + 30¢ (international +1.5%, conversion +1%), and
Billing 0.7% of billing volume. Taken as 3.6% + 30¢ an invoice.

**Storage.** Measured with `crates/ferricheck-server/examples/storage.rs`:
a million HTTP runs of one check recorded through `engine::record`, the
path a runner's report takes, into a scratch database, then the `runs`
partitions' heap, TOAST and indexes after `VACUUM FULL`. A run of an API's
health endpoint (two assertions, the timings, eight response headers, an
86-byte JSON body, the exchange with its TLS certificate):

| | Table | Indexes | Total | A run |
|---|---|---|---|---|
| Without readings | 1,638 MB | 131 MB | 1,770 MB | 1,769 bytes |
| With readings (two values) | 2,048 MB | 131 MB | 2,179 MB | 2,179 bytes |

Recorded at 940 runs a second by twelve writers. The figures below use
2,179 bytes: a check that reads values keeps where each came from.

Volumes for Postgres beyond the control plane's disk are taken at €0.05 a
GB-month; Hetzner prices volumes in its console rather than on its public
pages, so this figure is an assumption to confirm there.

**The model, measured.** `just ai-eval` against the real model
(2026-11-16, Sonnet 5.5 at medium effort for the agent and low for
explanations, Haiku 5.5 for triage):

- An explanation: 0.91 cents on average over eight (0.44 to 1.20 cents).
  The plans' guard on explanations (`ai_monthly_cents`, never shown) is
  five times the month's count at a cent each: $2.50, $25, $100 and
  $1,000.
- Writing a check: 10.8 cents on average over nine that ended with a
  passing check proposed (5 to 15.5 cents, 6 to 14 turns, under 65
  seconds); a goal the site cannot meet stops after 3 turns and 7 cents.
- Working an incident: 6.3 cents on average over nine (2 to 10.8 cents,
  2 to 8 turns, under a minute).

## A browser minute

A runner has two browser slots. At 50% utilisation (schedules bunch on the
minute, and a location needs headroom for retries and sessions), a runner
sells 43,200 browser minutes a month:

| Location | Runner | Cost a browser minute |
|---|---|---|
| Europe | CAX11 €6.49 | $0.000165 |
| US | CPX21 €32.49 | $0.000827 |
| Singapore | CPX22 €26.99 | $0.000687 |
| Three-region mean | | $0.000560 |

Pro bills a minute past its included 2,000 at $0.0025: 15 times its cost
in Europe, 3 times in the US, 4.5 times on the three-region mean. Team
bills $0.002 past 10,000: 12, 2.4 and 3.6 times. Artifact upload traffic is
inside each server's included volume at these sizes (`regions.md`).

## The agent

The plans include agent credit at list price: $1, $10, $50, $500. Past it,
Pro and Team are billed $1.30 for each dollar of model cost (Stripe's agent
price, 1.3 cents a cent). Of that $1.30, Stripe takes about $0.05, leaving
$0.25 a dollar, 19% of what is billed. Free and a trial stop at the credit.
An organization with its own Anthropic key costs nothing in model spend.

A run's budget caps its cost. The defaults are about three times the most
a scenario used: 40 turns, 10 minutes and $0.50 to write a check (against
14 turns and $0.155), 25 turns, 10 minutes and $0.35 for an incident
(against 8 turns and $0.108). At the measured averages Pro's $10 covers
about 92 checks written, or 160 incidents, a month.

## Each plan

Worst case: every limit used for the whole month (every check at the
fastest interval from every location it may use, every run kept for the
plan's retention, every included browser minute, the whole agent credit,
every explanation). Typical: a third of the minutes, a fifth of the credit,
a tenth of the explanations and a twentieth of the worst case's runs.

| | Free | Pro | Team |
|---|---|---|---|
| Price a month | $0 | $29 | $99 |
| Runs kept, worst case | 86,400 | 25,920,000 | 777,600,000 |
| Their storage | 0.2 GB | 56.5 GB | 1,694 GB |
| Storage a month | $0.01 | $3.11 | $93.19 |
| Included minutes, Europe | $0.01 | $0.33 | $1.65 |
| Agent credit | $1 | $10 | $50 |
| Explanations | $0.45 | $4.53 | $18.12 |
| Stripe | $0 | $1.34 | $3.86 |
| Worst cost, Europe | $1.47 | $19.31 | $166.83 |
| Worst margin, Europe / three regions | -$1.47 / -$1.50 | $9.69 / $8.90 | -$67.83 / -$71.77 |
| Typical cost, Europe | $0.25 | $4.06 | $20.89 |
| Typical margin, Europe / three regions | -$0.25 / -$0.26 | $24.94 / $24.67 | $78.11 / $76.80 |

Worst-case runs are the plan's checks times its locations a check times
its retention in days times the runs a day at its fastest interval: 10 ×
1 × 30 × 288 on Free, 100 × 3 × 60 × 1,440 on Pro, 500 × 6 × 90 × 2,880 on
Team. Three regions price the included minutes at the three-region mean.

Pro and Team pay for themselves at typical use with a wide margin. Pro
does at its worst too: its agent credit ($10) is the largest cost, and
500 explanations come to $4.53. Team's worst case does not: the runs a
500-check, 30-second, six-location organization keeps for 90 days dominate
everything else. The worst case is the one to watch in the operator's
metrics, and the lever is the retention, not the price.

A Free organization costs about $0.25 a month at typical use, most of it
the agent's credit, and at most about $1.50.

## Break-even

Fixed costs: $36.84 a month with Europe only, $102.27 with a runner in the
US and Singapore as well. At Pro's typical margin ($24.94 in Europe,
$24.67 across three regions), Europe-only breaks even at two Pro
organizations and three regions at five, before carrying Free
organizations at about $0.25 each. One European runner holds the included
minutes of about 21 Pro organizations used to the full at 50%
utilisation; the next runner is another €6.49.
