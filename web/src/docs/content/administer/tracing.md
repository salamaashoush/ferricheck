---
summary: Correlate runs with your own traces and export ferricheck's spans over OpenTelemetry.
---

Under Settings, Observability:

- Trace propagation (on by default) sends a W3C `traceparent` with a fresh
  trace id per run on every request of HTTP and multistep checks, with an
  optional `tracestate`. A browser check sends it only to the hosts it names
  under Trace hosts, so analytics and other third parties never see it. A check that sets its own `traceparent` header
  keeps it. The run page shows the trace id, linked through the trace link
  template you set (`https://tracing.example.com/trace/{traceId}`).
- OpenTelemetry export sends one span per run to an OTLP/HTTP endpoint,
  JSON encoded, with `ferricheck.check.*`, `ferricheck.location.*`,
  `ferricheck.run.*` and `ferricheck.timing.*_ms` attributes and the run's
  own trace and span ids, so the target's spans appear under it. A base URL
  gets `/v1/traces` added. Headers (an API key) are stored encrypted and
  never shown again. Spans travel the notification outbox, so a collector
  that is down receives them once it is back; one that refuses a span with
  a 4xx other than 408 or 429 is not retried. The page shows how the last
  export went. The endpoint must be HTTPS (or HTTP to localhost) and, like
  webhooks, may not be a private address unless
  `FERRICHECK_ALLOW_PRIVATE_EGRESS` is set.

Every run also records the runner, its version, its ferridriver build and,
for browser and performance checks, the browser and its version, and keeps
them after the run's job is deleted.
