---
summary: How long runs and their artifacts are kept, and exporting everything the organization holds.
---

Settings, Data sets how long this organization keeps its run history,
artifacts and audit log, at most what its plan allows, and the most any
check may keep of its trace and video; one that sets nothing keeps what its
plan allows (Free: run history and audit 30 days, artifacts 7). Shorter
retention applies at the next hourly maintenance; shorter artifact
retention also brings forward the expiry of artifacts already kept. A
capture limit refuses checks asking for more and holds existing ones to it
when they run, tests included.

## Run history

A check's run history holds every run, in full, for its first 30 days.
From then until the end of the history it holds the runs people open:
each failure, each pass that took a retry, and the runs either side of
every change of status at a location, in full; and every run of every hour,
counted in the check's hourly history (runs, failures, degraded and flaky
runs, uptime and latency percentiles, per location, and the runs not
judged). The check's charts and uptime, reports, usage and the data
export all read the hourly history, so they answer the same for a day last
week and a day two months back. The check's
Runs tab lists its runs and, below them, its history hour by hour
(`GET .../checks/{id}/history`).

A plan's comparison names both: Team keeps 90 days of run history, every
run for 30. A server of your own sets the second with
`FERRICHECK_RUN_DETAIL_DAYS` ([Configuration](/docs/self-hosting/configuration)),
up to its whole retention.

The same page downloads everything the organization holds as JSON Lines
(`GET /api/v1/orgs/{org}/data-export`): its settings, checks and their
history, alerting, incidents, status pages, members, keys, runs, each
check's hourly history and the audit log, without secret values, tokens or channel credentials. Deleting the
organization (General) takes effect at once and frees its address; its
artifacts are then removed from storage and its records from the database
within a few minutes.
