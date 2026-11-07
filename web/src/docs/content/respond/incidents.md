---
summary: Incidents from a check's failures or opened by hand, acknowledged, resolved, attached and written up.
---

An incident is the team's account of one problem in one project. A check opens one when it keeps failing; anyone who responds in the project can open one by hand for a problem no check caught. Incidents are numbered across the organization, INC-42, which is how people name them in chat, search and the CLI (`ferricheck incidents get 42`).

## Working an incident

- **Acknowledge** tells everyone, and the incident tools it reached, that someone is on it, and stops its escalation.
- **Comments**, severity and assignee changes land on its timeline.
- **Resolve** closes it, as fixed or as not an incident, a false alarm left out of incident counts. A check's incident also resolves itself when the check recovers.
- An email's acknowledge and resolve links work without signing in, for the person they were sent to.

## Attaching incidents

When several incidents are one outage, attach each to the one the team works. An attached incident keeps its own lifecycle but stops paging; the parent pages for the outage, and its postmortem covers its children.

## Telling customers

From an incident, open a status report on a [status page](/docs/respond/status-pages) naming the components it affects, and post updates as it moves from investigating to resolved. Comments never reach customers.

## Postmortems

A resolved incident's postmortem is written in the app: its summary, impact and root cause, key timeline events, and follow-ups with owners and due dates. A published postmortem appears on the status pages that showed the incident.
