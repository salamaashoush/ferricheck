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

**Run history.** Every run's full row is kept for the detail term, 30 days
(`FERRICHECK_RUN_DETAIL_DAYS`); runs are partitioned by week, and a week is
compacted once it is wholly past the term, so a run's row lives 30 to 37
days. Past it a check keeps its failures, its flaky passes and the runs
either side of each change of status, and its hourly rollups, for the
plan's retention. Measured with
`crates/ferricheck-server/examples/history.rs`: a week of HTTP runs of the
same shape as above, of 500 checks (a million runs) and 5,000 (ten
million) at two locations with one run in 200 of each failing. They are
seeded past the term as a database from before the history would hold
them, then backfilled and compacted:

| | 1,000,000 runs | 10,000,000 runs |
|---|---|---|
| Backfill (rollups and changes of status) | 31.2 s, 32,101 runs a second | 292.3 s, 34,212 runs a second |
| Compaction | 4.9 s: copy and verify 3.2 s, swap 0.12 s, clear and drop 1.6 s | 43.4 s: copy and verify 32.8 s, swap 0.68 s, clear and drop 9.9 s |
| Longest a run list waited meanwhile | 57 ms | 504 ms |
| The week before | 2,048 MB table, 207 MB indexes | 20,485 MB table, 2,074 MB indexes |
| Its kept runs after | 14,000 rows (1.4%), 28 MB, 2 MB indexes | 140,000 rows (1.4%), 286 MB, 29 MB indexes |
| Hourly rollups | 168,001 rows, 311 bytes each | 1,670,004 rows, 312 bytes each |

Both grow with the rows and nothing else. At 100 million runs (a Team
organization's worst case keeps about 320 million in full) the one-time
backfill takes about 45 minutes, a check and a week at a time. A week
compacts in about 45 seconds for every 10 million rows it holds, so 100
million rows take about 7.5 minutes across the weeks they fill. The swap
holds `runs` while it brings the copy up to date with the runs that
changed or went since it began and puts it in their place, so readers
and writers of runs wait for it: under 0.7 seconds for a week of 10
million rows, as it reads only the kept runs and the changes. The
figures below take 1.4% of runs kept and 311 bytes a check, location and
hour.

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
fastest interval from every location it may use, every run kept in full
for 37 days and its history for the plan's retention, every included
browser minute, the whole agent credit, every explanation). Typical: a
third of the minutes, a fifth of the credit, a tenth of the explanations
and a twentieth of the worst case's runs.

| | Free | Pro | Team |
|---|---|---|---|
| Price a month | $0 | $29 | $99 |
| Runs kept in full, worst case | 86,400 | 15,984,000 | 319,680,000 |
| Runs kept past the detail term | 0 | 139,104 | 6,410,880 |
| Hourly rollups | 7,200 | 432,000 | 6,480,000 |
| Their storage | 0.2 GB | 35.3 GB | 712.6 GB |
| Storage a month | $0.01 | $1.94 | $39.19 |
| Included minutes, Europe | $0.01 | $0.33 | $1.65 |
| Agent credit | $1 | $10 | $50 |
| Explanations | $0.45 | $4.53 | $18.12 |
| Stripe | $0 | $1.34 | $3.86 |
| Worst cost, Europe | $1.47 | $18.14 | $112.82 |
| Worst margin, Europe / three regions | -$1.47 / -$1.49 | $10.86 / $10.07 | -$13.82 / -$17.77 |
| Typical cost, Europe | $0.25 | $4.00 | $18.18 |
| Typical margin, Europe / three regions | -$0.25 / -$0.26 | $25.00 / $24.74 | $80.82 / $79.50 |

Runs kept in full are the plan's checks times its locations a check times
the runs a day at its fastest interval times the days a row lives. That is
10 × 1 × 288 × 30 on Free, whose history ends with the detail term, 100 ×
3 × 1,440 × 37 on Pro and 500 × 6 × 2,880 × 37 on Team. Runs kept past the term
are 1.4% of the rest of the retention's runs, as measured above. Rollups
are checks times locations times 24 hours times the retention. At 2,179
bytes a run and 311 a rollup, Team's worst case is 713 GB, where keeping
every run 90 days was 1,694 GB. Three regions price the included minutes at
the three-region mean.

Pro and Team pay for themselves at typical use with a wide margin. Pro
does at its worst too: its agent credit ($10) is the largest cost, and 500
explanations come to $4.53. Team's worst case still does not, by $13.82:
the 30 days of every run of a 500-check, 30-second, six-location
organization are $31 of storage, the week a row may wait for its partition
to be compacted another $7, and the agent's credit $50. A failing check
keeps every row for the retention, so an organization whose checks all
fail all month keeps what the previous model counted (1,694 GB on Team).
The worst case is the one to watch in the operator's metrics; the levers
are the detail term and the agent credit, not the price.

A Free organization costs about $0.25 a month at typical use, most of it
the agent's credit, and at most about $1.50.

## Break-even

Fixed costs: $36.84 a month with Europe only, $102.27 with a runner in the
US and Singapore as well. At Pro's typical margin ($25.00 in Europe,
$24.74 across three regions), Europe-only breaks even at two Pro
organizations and three regions at five, before carrying Free
organizations at about $0.25 each. One European runner holds the included
minutes of about 21 Pro organizations used to the full at 50%
utilisation; the next runner is another €6.49.
