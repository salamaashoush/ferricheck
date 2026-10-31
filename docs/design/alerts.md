# Alerts: channels, routes, escalation and on-call

How ferricheck tells people about incidents, and the decisions behind it.
ARCHITECTURE.md "Alerting" holds the mechanism; DESIGN.md holds the pages.

## Where it started

- Escalation paged channels, never people: "on call" was an email list
  edited by hand. Steps waited from the incident's opening and stopped after
  the last one; repeating lived on routes as reminders.
- Deleting a channel deleted its routes, its delivery history and its
  incident links, and emptied escalation steps so they paged no one.
  Deleting a policy deleted every route that used it.
- An incident that opened during maintenance or a mute was never paged.
  Changing routes mid-incident left incident tools holding alerts that
  never resolved, and an edited route changed an open incident's escalation.
- A failed page showed only in an organization-wide log mixed with webhook
  traffic. Channel health was a switch. Location alerts were configured in
  Settings, apart from routes.

## What competitors do

PagerDuty, Opsgenie, incident.io, Better Stack, Checkly, Datadog, Grafana
and Rootly were read from their own docs.

- **Two kinds of destination.** Every product with on-call keeps shared,
  credentialed endpoints (webhooks, Slack, PagerDuty keys) as organization
  objects, and pages people through their own contact methods and rules.
- **Escalation** is steps of a delay and targets, a bounded repeat (PagerDuty
  9, Rootly 9, Datadog 10) and an acknowledgement that can time out
  (PagerDuty, Datadog, incident.io). Acknowledging stops it; resolving ends it.
- **Schedules** are a time zone, layers with a shift length, handoff and
  optional hours, overrides on top, a computed final schedule, an iCal feed
  and a who-is-on-call API. Edits apply from now on.
- **Delivery logs** per channel exist in Checkly (last retry only) and
  Grafana (a row per attempt). Grafana shows the latest status per contact
  point.
- **Delete** of something in use is refused with the dependents named
  (Grafana, the PagerDuty API, Opsgenie). PagerDuty snapshots the policy
  onto each open incident.

## Decisions

- **Five things, each with one job.** A route chooses which incidents go
  where; a channel is a shared destination; an escalation policy pages
  until someone acknowledges; an on-call schedule says who that is now; a
  person's contact methods and rules say how to reach them.
- **Every matching route applies, plus a fallback.** A project's team and
  the organization's operators both hear; the organization's fallback route
  catches what no route covers. First-match routing would make order
  something to manage across two levels, for no gain the fallback lacks.
- **Repeat is the policy's.** Route reminders became policy repeats: one way
  to say "keep paging".
- **A step waits after the step before**, so a repeat round has a meaning.
- **An open incident pages by a copy of its plan**, and resolution reaches
  everyone it paged.
- **Held, not dropped.** A page that falls in a mute or maintenance window
  goes out when the window ends if the incident is still open.
- **Delete refuses while anything depends on it**, naming what; channels and
  schedules are deleted softly and restorable for 30 days.
- **Organization-owned channels, policies and schedules**, as the projects
  redesign decided: they hold credentials and people's time and are shared.
- **No auto-disable** of a failing channel beyond `410 Gone`: admins are told
  instead, so a pager channel that broke keeps trying once fixed.
- **Web push before SMS and voice**, which need a paid provider and metering.

## Phases

1. **Integrity** (built): runs with copied plans, held pages, recipients,
   refusing deletes, soft-deleted channels, unique names, relative delays,
   repeat and acknowledgement timeout, `alerts.read`, events published.
2. **Channels and deliveries** (built): the channel page, health, a
   delivery per attempt at both levels, the incident's Paging section,
   admins told once when a channel starts failing.
3. **Routing and escalation** (built): severities, infrastructure routes
   replacing the Observability card, the fallback route, the policy page,
   the check's Alerts tab.
4. **On call** (built): schedules, people as targets, contact methods, rules, the
   calendar feed.
5. **Acknowledge anywhere** (built): links in emails and push, inbound sync from
   PagerDuty, JSM and incident.io.
