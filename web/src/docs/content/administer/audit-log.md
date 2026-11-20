---
summary: Every change in the organization, who made it and how, and its export.
---

Admins read it under Settings, Audit log, filtered by who, what, resource
and dates, and download it as JSON Lines (`GET
/api/v1/orgs/{org}/audit/export`, same filters). Each entry names the
actor as they were then, how they authenticated (web, API key, MCP with
the client's name, a CI job's exchanged token, password, GitHub, Google, or
ferricheck itself), the
address and user agent, and for check and settings edits what changed.
Sign-ins, failed sign-ins and account changes appear in each of the
person's organizations.

To deliver it to an S3-compatible bucket or to Splunk's HTTP Event
Collector, add an [audit destination](/docs/administer/audit-destinations).
To stream it to any other SIEM or log drain, point a webhook channel at the
collector and turn on its audit stream (or subscribe it to
`audit.recorded`). Entries arrive signed, as `{ "type": "audit.recorded",
"timestamp", "data": <entry> }`, retried for about two hours, and logged
with every other delivery.
