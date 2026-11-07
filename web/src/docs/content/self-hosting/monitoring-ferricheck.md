---
summary: Health endpoints, metrics, Prometheus rules and a dashboard for an install.
---

ferricheck alerts its operator about its own health through the same
channels and routes as everyone else's infrastructure alerts. Set
`FERRICHECK_OPERATOR_ORG` to the slug of the organization the platform team
works in, and give it a route for infrastructure alerts (Alerts, Routes);
without a route its fallback route, or its owners and admins by email, hear
them. Every 30 seconds one replica reads the database and alerts when a
condition has held long enough, and once more when it clears
(`platform.degraded` and `platform.recovered`, each with the condition as
its deduplication key):

- **The scheduler falling behind**: a due schedule waited over a minute,
  for two minutes. Checks start late.
- **The queue growing**: work a runner could take (one with the capability,
  under its location's cap) waited over five minutes, for five minutes.
- **A public pool without runners**: one with queued work or a warm floor
  and no runner online, for five minutes.
- **Deliveries failing**: at least five alert deliveries in the last 15
  minutes failed, and at least half of them, for five minutes.
- **Operator key rewrapping stuck**: values are still under an earlier
  operator key and none has moved for ten minutes.
- **The database near its connection limit**: 80% of `max_connections` in
  use, for five minutes (critical).
- **Replicas disagreeing**: live replicas run different releases, seal under
  different operator keys (critical), have clocks more than two seconds
  off the database's, or one of several has no `FERRICHECK_INTERNAL_URL`,
  for ten minutes.

Every replica says what it runs every 30 seconds and that it has gone when
it stops (`replicas`), which is how replicas that disagree show.

`/metrics` carries the same readings from any replica:
`ferricheck_scheduler_lag_seconds`, `ferricheck_queue_oldest_seconds`,
`ferricheck_pools_without_runners`,
`ferricheck_deliveries_recent{outcome}`, `ferricheck_reseal_pending`,
`ferricheck_database_connections{state}`,
`ferricheck_replicas{version,operator_key}`,
`ferricheck_replica_clock_skew_seconds` and
`ferricheck_platform_condition{condition}` (1 while a condition has alerted
and not cleared), beside the queue and pool series (Autoscaling a pool).

`deploy/helm/ferricheck/files/prometheus-rules.yaml` holds recording rules
and alerts on them, for a Prometheus that pages on its own, including
`FerricheckMetricsAbsent` when no replica is scraped at all, which no alert
from ferricheck can say. `prometheus-rules.test.yaml` beside it tests them
(`promtool test rules`). `grafana-dashboard.json` is a dashboard of the
same, with a Prometheus data source chosen when it is imported. The Helm
chart installs them with `monitoring.prometheusRule.enabled` and
`monitoring.grafanaDashboard.enabled` (a ConfigMap labelled for Grafana's
dashboard sidecar); outside Kubernetes, load the rules file into
Prometheus and import the dashboard.
