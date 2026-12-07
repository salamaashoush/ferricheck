---
summary: Multi-window, multi-burn-rate Service Level Objectives, error budget tracking, and burn-rate alerting.
---

A **Service Level Objective (SLO)** turns raw synthetic check runs into an error budget over a rolling compliance window and alerts your team when that budget is burning too fast. ferricheck implements the Google SRE Workbook multi-window, multi-burn-rate model so sudden outages page quickly while recoveries clear immediately without waiting for long windows to drain.

Manage SLOs for a project under {% app path="/[org]/[project]/slos" %}SLOs{% /app %}.

## SLIs and compliance windows

Each SLO evaluates judged, non-maintenance runs across either all checks in a project or a specific set of checks:

- **Availability**: a run is bad when its status is failed or error.
- **Latency budget**: a run is bad when it fails or its duration exceeds a configured `latencyThresholdMs`.

Configure a **target percentage** (such as `99.9%` or `99.95%`) and a **rolling window** (default `30` days, up to `365` days). Every SLO page displays the live error budget remaining, current burn rate, estimated time to budget exhaustion, and a daily burn-down chart.

## Multi-window burn-rate alerting

Each burn-rate rule evaluates both a **long window** and a paired **short window**. A rule fires only when both windows exceed the burn-rate threshold and the long window contains at least `minRunsForAlert` judged runs (default `10`).

By default, new SLOs use three Google SRE burn-rate rules:

| Rule        | Severity | Burn rate | Long / short window | Budget consumed          |
| ----------- | -------- | --------- | ------------------- | ------------------------ |
| Fast burn   | Critical | `14.4x`   | 1h / 5m             | 2% of 30d budget in 1h   |
| Medium burn | Major    | `6.0x`    | 6h / 30m            | 5% of 30d budget in 6h   |
| Slow burn   | Minor    | `3.0x`    | 24h / 2h            | 10% of 30d budget in 24h |

When a rule transitions state, ferricheck emits `slo.burn_rate.firing` and `slo.burn_rate.resolved` events through your project's [alert routes](/docs/respond/alerts) and [webhooks](/docs/respond/webhooks).

## API

SLOs can be managed programmatically through the REST API:

```shell
curl -sS -X POST "{% var "origin" /%}/api/v1/orgs/{% var "org" /%}/projects/{% var "project" /%}/slos" \
  -H "Authorization: Bearer $FERRICHECK_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "Checkout availability",
    "targetPct": 99.9,
    "windowDays": 30,
    "sliKind": "availability",
    "checkIds": []
  }'
```

Key endpoints (documented in the [API reference](/docs/api)):

- `GET /api/v1/orgs/{org}/projects/{project}/slos` — list project SLOs.
- `POST /api/v1/orgs/{org}/projects/{project}/slos` — create an SLO.
- `PATCH /api/v1/orgs/{org}/projects/{project}/slos/{slo}` — update target, checks, or burn-rate rules.
- `GET /api/v1/orgs/{org}/projects/{project}/slos/{slo}/status` — live error budget, per-rule burn-rate verdicts, and daily burn-down points.
- `DELETE /api/v1/orgs/{org}/projects/{project}/slos/{slo}` — delete an SLO.
