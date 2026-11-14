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
- **Email not going out**: a sign-up, invitation or password reset email
  has waited over ten minutes, for five minutes. They are retried until
  their links expire; give the operator organization a route that is not
  email (Slack, a webhook, a pager), or this alert waits for the same SMTP
  server.
- **Operator key rewrapping stuck**: values are still under an earlier
  operator key and none has moved for ten minutes.
- **The database near its connection limit**: 80% of `max_connections` in
  use, for five minutes (critical).
- **Usage reports not reaching Stripe**, on a server that bills: an hour's
  browser minutes have waited 30 minutes to be sent, for five minutes, or
  Stripe refused a report outright (critical); or a deleted organization's
  subscription has waited seven hours to be cancelled, or Stripe refused
  to cancel it (critical). Usage sent after an invoice
  is finalized is not billed
  ([Billing with Stripe](/docs/self-hosting/billing)).
- **Replicas disagreeing**: live replicas run different releases, seal under
  different operator keys (critical), have clocks more than two seconds
  off the database's, or one of several has no `FERRICHECK_INTERNAL_URL`,
  for ten minutes.

Every replica says what it runs every 30 seconds and that it has gone when
it stops (`replicas`), which is how replicas that disagree show.

`/metrics` carries the same readings from any replica:
`ferricheck_scheduler_lag_seconds`, `ferricheck_queue_oldest_seconds`,
`ferricheck_pools_without_runners`,
`ferricheck_deliveries_recent{outcome}`, `ferricheck_mail_pending`,
`ferricheck_mail_oldest_seconds`, `ferricheck_reseal_pending`,
`ferricheck_database_connections{state}`,
`ferricheck_billing_reports{state}`,
`ferricheck_billing_reports_oldest_seconds`,
`ferricheck_billing_cancellations{state}`,
`ferricheck_replicas{version,operator_key}`,
`ferricheck_replica_clock_skew_seconds` and
`ferricheck_platform_condition{condition}` (1 while a condition has alerted
and not cleared), beside the queue and pool series (Autoscaling a pool).

Each replica also times its own work, as Prometheus histograms in seconds
with buckets from 5 ms to an hour:

- `ferricheck_http_request_duration_seconds{method,route,status}`: every
  request, until its response's headers, by the route it matched
  (`/api/v1/orgs/{org}/checks`, never the path as sent) and the class of
  its status (`2xx`, `4xx`, `5xx`). A long poll, such as a runner's claim
  or a wait on a job, counts the whole wait.
- `ferricheck_claim_wait_seconds{outcome}`: how long a runner's claim
  waited before it answered, `offered` with work or `empty` when its wait
  ran out.
- `ferricheck_job_queue_age_seconds{kind}`: how long each job waited from
  falling due until a runner took it, by kind (`run`, `trial`, `session`,
  `suite`, `listing`).
- `ferricheck_notification_delay_seconds{urgency}`: from a message queued
  to its delivery, by urgency (`page`, `acknowledgement`, `recovery`,
  `event`). A rule that pages a person after some minutes counts them.
- `ferricheck_database_pool_wait_seconds{pool}`: how long a connection
  took to come from the API's pool and the background loops' (`api`,
  `background`), asked once a second, which is what a request or a loop
  would have waited then.

## A dead-man's switch

None of the above can say that ferricheck has stopped altogether: a host
that is down sends nothing. `FERRICHECK_OPERATOR_HEARTBEAT_URL` points the
platform at an outside service that alerts when it stops hearing from it,
such as a healthchecks.io check's ping URL. Whenever a scheduled run (or
its retry) of a check in `FERRICHECK_OPERATOR_ORG` passes, the run's
transaction queues a heartbeat in the same outbox alerts go through, at
most one a minute, and the notifier fetches the URL. The pings therefore
stop when the scheduler, every runner of those checks, recording runs or
delivering alerts does, not only when a process stops answering. A ping
the far end refuses is not retried, since a late one would vouch for a
platform that may have stopped since; the next passing run sends a fresh
one. Heartbeats are not in the organization's delivery log.

Give the operator organization one check whose passing proves the
platform end to end, such as a browser check of the public sign-in page
every five minutes from the location the customers' runners serve, and set
the switch's period to that interval with a grace of two or three more.
Watch the public URL from outside as well (an uptime service), which also
covers a broken TLS certificate or DNS.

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
