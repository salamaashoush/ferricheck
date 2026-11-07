---
summary: How long runs and their artifacts are kept, and exporting everything the organization holds.
---

Settings, Data sets how long this organization keeps raw runs, artifacts
and its audit log, at most what its plan allows, and the most any check may
keep of its trace and video; one that sets nothing keeps what its plan
allows (free: runs and audit 30 days, artifacts 7). Shorter retention
applies at the next hourly maintenance; shorter artifact retention also brings forward the expiry of
artifacts already kept. A capture limit refuses checks asking for more and
holds existing ones to it when they run, tests included.

The same page downloads everything the organization holds as JSON Lines
(`GET /api/v1/orgs/{org}/data-export`): its settings, checks and their
history, alerting, incidents, status pages, members, keys, runs and audit
log, without secret values, tokens or channel credentials. Deleting the
organization (General) takes effect at once and frees its address; its
artifacts are then removed from storage and its records from the database
within a few minutes.
