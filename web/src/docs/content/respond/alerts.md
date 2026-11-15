---
summary: How people hear about incidents: routes, channels, escalation policies, on-call schedules and the delivery log.
---

When a check opens an incident, ferricheck decides who hears about it and keeps paging until someone does. All of it is under **Alerts**.

## Routes

A route says which incidents go where: every check of a project, the checks carrying a tag, one check, or a project's infrastructure (its locations, runners and tunnels), at the severities you choose. It sends to a channel, or to an escalation policy that pages people. A project's admins manage its routes; the organization's admins manage routes that cover every project.

Every route that matches applies. An incident no route covers goes to the organization's fallback route, which until you change it emails the organization's owners and admins.

## Channels

A channel is a shared destination: email, Slack, Microsoft Teams, Discord, a webhook, PagerDuty, Jira Service Management, incident.io, ServiceNow or Jira. Each shows its health from its latest deliveries, and **Send test** sends a sample alert and says what the far end answered. A channel in use cannot be deleted until nothing names it; a deleted one can be restored for 30 days. Webhooks are signed; see [Webhooks](/docs/respond/webhooks).

## Escalation policies

A policy pages in steps: each step waits after the one before, then pages people, whoever is on call in a schedule, or channels. It can repeat, and acknowledging the incident stops it. An open incident keeps paging by the policy as it was when it opened, so an edit never changes an escalation in flight.

## On call

A schedule has a time zone, rotations of people with a shift length and optional weekly hours, and overrides on top. **Take cover** puts you on call over someone's shift. Each person sets how they are paged, by email and browser push, at once or after a delay, under their account.

## Texts and calls

Where the server pages by phone, each person can add their number under **Account**, **Paging** and enter the code texted to it; their rules then offer a text and a call beside email and push. Reply to a page's text with the four-digit code it carries, or ACK for the latest, and the incident is acknowledged as you; in a call, press 1. A text that was not delivered or a call nobody answered shows on the incident's timeline. Texting STOP to the number stops texts to you (calls still come) until you text START. Each plan includes a number of texts and calls a month for the organization; past it, those pages go by email.

## Maintenance and mutes

Alerts that fall in a [maintenance window](/docs/respond/maintenance) or a mute are held, not dropped: they go out when the window ends if the incident is still open.

## Deliveries

Every alert sent is in the delivery log with what the channel answered; a failed one retries on its own, and a delivery can be sent again by hand.
