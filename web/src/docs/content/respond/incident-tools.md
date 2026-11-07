---
summary: Send incidents to PagerDuty, Jira Service Management and incident.io, and take acknowledgements back.
---

- Jira Service Management: create an API integration under Operations and
  paste its key. Alerts are created with the incident id as the alias and
  acknowledged and closed by it.
- incident.io: create an HTTP alert source and enter its ID (the end of its
  URL) and secret. Alerts fire and resolve under the incident id; incident.io
  has no acknowledged state.
- ServiceNow: a user with the `evt_mgmt_integration` role. Events go to
  `/api/global/em/jsonv2` with the incident id as `message_key`; resolution
  sends severity 0, which closes the alert.
- Jira issue: an account email and API token, a project key and issue type.
  One issue per incident, commented on when it is acknowledged and resolved;
  with a resolve transition ID it is also moved, for example to Done.

## Acknowledging from PagerDuty, Jira Service Management or incident.io

A channel to one of these tools can take back what happens there: an
alert acknowledged or resolved in the tool acknowledges or resolves the
incident in ferricheck. The channel's page gives the address,
`<public URL>/api/v1/inbound/<channel id>`; set it up in the tool, then
put the secret under the channel's Edit, Signing secret:

- PagerDuty: a generic v3 webhook subscription on the service, for
  `incident.acknowledged` and `incident.resolved`; paste the signing
  secret PagerDuty shows.
- Jira Service Management: an outgoing Webhook integration (Premium or
  Enterprise) for Acknowledge and Close, with the header
  `Authorization: Bearer <secret>` and a secret of your own of 16
  characters or more; enter the same secret.
- incident.io: a webhook endpoint for escalation status updated and alert
  resolved; paste its signing secret (`whsec_...`).

A request that does not verify is answered 401 and changes nothing. The
timeline says where it came from ("In PagerDuty, by Ana Example") and the
audit log records the `inbound` method; the tool is not sent back the
acknowledgement it reported. Emails, push notifications and chat messages
carry an "Acknowledge or resolve" link to `/respond/<token>`: one sent to
a person acts as them, without signing in, for 14 days or until the
incident is resolved, recorded with the `link` method; one in a chat room
asks whoever opens it to sign in. The delivery log keeps that a link was
sent, never the link.
