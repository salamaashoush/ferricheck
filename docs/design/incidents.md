# Incidents and status pages

How ferricheck models an outage from the moment a check fails to the
write-up after it, and what customers read on a status page meanwhile.
`DESIGN.md` holds the components and the status vocabulary;
`ARCHITECTURE.md` (Incidents and status pages) holds the tables, the
loops and the caches. This document is the product design the two serve.

## The model

- **Incident.** The team's own account of one problem, in one project:
  opened by a check's failures or by hand, acknowledged, resolved. It is
  numbered across the organization (INC-42), which is how people name it
  in chat, the CLI (`ferricheck incidents get 42`) and search. It ends
  either `fixed` or `not_an_incident`, a false alarm that is left out of
  incident counts and times and never asks for a postmortem.
- **Attached incident.** An incident may be attached to one other open
  incident of the organization, its parent, in any project the person
  responds in. The child keeps its own lifecycle (a check's incident
  still resolves when the check recovers) but stops paging. Attaching
  calls `alerts::incident_attached`, which stops its escalation runs,
  recording that they stopped because it was attached to INC-n (the Paging
  section, the API, the CLI and MCP all say so), and withdraws its delayed
  pages; acknowledging it later does not restart them. The parent pages for
  the outage. Detaching a child still open resumes each run at the step it
  had reached; one acknowledged or resolved meanwhile resumes nothing. The
  parent
  lists its children, publishing from it ticks the pages showing their
  checks, and its postmortem covers them. One level only: a parent is
  never itself attached, and an incident with children is not attached
  elsewhere. Resolving the parent leaves the children to resolve on their
  own. A child whose parent is in a project the reader does not reach says
  "Attached to an incident in another project".
- **Status page.** The organization's public page, owned by no project:
  components grouped as readers think of the service, reports, history,
  subscriptions. A guest sees a page only when it shows one of their
  projects' checks, and only those components.
- **Component.** A thing readers recognise ("Card payments"), following
  zero or more checks. Its public status comes only from reports: under
  maintenance while a maintenance report names it, else the worst impact
  an open report gives it, else operational. A failing check never turns
  a component red on its own; automation (below) writes a report that
  does.
- **Status report.** The public account of one outage or one maintenance
  on one page, told as a stream of updates that are never overwritten. An
  incident report goes investigating, identified, monitoring, resolved; a
  maintenance report scheduled, in progress, completed. Each update names
  what each affected component suffers (degraded, partial outage, major
  outage, maintenance). It links any number of incidents from any project,
  which is the cross-link both ways: the incident's rail lists its
  reports, the report's rail its incidents.
- **Postmortem.** One document per incident: drafted, in review,
  completed, with the timeline events marked as key and a shorter public
  text the team may publish under the incident's reports.
- **Follow-up.** What the team will change because of an incident: owned,
  dated, open until done or decided against. Every project's are listed
  in one place (Incidents, Follow-ups) beside the incidents.
- **Subscriber.** A reader of one page who confirmed an email address or a
  webhook URL, hearing about every component or chosen ones.
- **Maintenance announcement.** A maintenance window told on a page. Each
  occurrence of the window becomes a maintenance report.

Notices are gone: reports replace them outright, and migration 0095 turned
every notice into a report with one update.

## Automation

A component chooses what happens when one of its checks opens an incident.
`off` does nothing. `draft`, the default for new components, writes a draft
report linked to the incident for a person to publish. `publish` publishes
one at once, at the component's impact and with its first message;
components that existed before reports were set to it, so their dot keeps
turning red on its own.
A cooldown keeps a flapping check from opening a report each time. When
every incident an automatic report links is resolved, the report resolves
with the component's last message; a report a person has touched leaves
automation and is theirs to close.

## Uptime

Public uptime is the readers' story, so it comes from reports, not runs:
each instant counts against a component by the worst impact any report gave
it then, a major outage fully and a partial outage 30%, degraded and
maintenance not at all (the Statuspage and Checkly formula). Overlapping
reports count once. Days follow the page's time zone, so a day around a
change of clocks is 23 or 25 hours. Measured availability from runs stays
in the SLA report, which is the team's story.

## Subscriptions

A page offers email, webhooks and Atom and RSS feeds, each switchable.
Email is double opt-in: the confirmation links to the manage page, where
the reader chooses components, and every message carries a one-click
unsubscribe (RFC 8058 `List-Unsubscribe`). A webhook subscriber gets
Standard Webhooks signed JSON, once the URL answers a test delivery, and
is retried ten times over about eight and a half hours before being disabled. Deliveries are
their own outbox (`status_deliveries`), separate from alert notifications,
because a page with thousands of subscribers needs a row per recipient and
a send rate, and paging needs neither.

What reaches a subscriber: a report published, each update posted with
"Notify subscribers" on, a public postmortem published, and each step of
announced maintenance. A subscriber to chosen components hears only about
reports naming one of them, or maintenance planned to take one down.

## Custom domains and appearance

A page may answer at a domain of the organization's. The admin enters it,
adds a CNAME naming this server, and verifies: the server looks the name
up and records `domain_verified_at` when the CNAME names it, or the
domain's addresses are this server's (an apex domain behind a flattening
DNS host). Only a verified domain answers; changing the domain clears the
verification. The web app rewrites a request on such a host to
`/status/~<host>/...` with TanStack Router's `rewrite`, and maps links
back, so every public route works at the domain root; the API resolves
`~<host>`. Certificates are the operator's proxy's: `GET
/api/v1/public/domains/check?domain=` answers Caddy's on-demand TLS `ask`.
Links in mail and feeds use the verified domain.

Appearance: a logo stored with the page (PNG, JPEG, WebP or SVG up to
512 KiB, served sandboxed, so readers' browsers never reach a third-party
host), an accent for the page's buttons that white text must read on at
4.5:1, refused otherwise, and the time zone its days and times follow.

## Maintenance on status pages

A maintenance window's model is unchanged. Announcing it on a page (from
the page's Reports tab or the window's menu) names the title, the message
and the components it takes down, prefilled from the components following
the window's checks. A loop claiming each announcement with `FOR UPDATE
SKIP LOCKED` keeps one report per occurrence in line with the window:
scheduled once announced, in progress at the start (the components show
under maintenance only from then), completed at the end. A scheduled
occurrence follows the window to new times and says so; one under way
takes the new end. A recurring window is told one occurrence at a time.
Deleting the window, or stopping the announcement, completes what the page
tells now as cancelled. A person may still post updates, or complete it
early, which the loop leaves alone.

## Screens

- **Incidents** (project and organization): the list with server-side
  filters (status, severity, words or a number), the INC number and title,
  a parent's attached count and a child's parent number beside the title
  (read out as "Attached to INC-n"), and a Postmortem column; the
  Follow-ups tab beside it.
- **Incident detail**: header with the state, the check or "Opened by
  hand", and the parent; the stat strip; tabs Timeline (key events are
  starred), Status updates and Postmortem; the rail's sections Ownership,
  Status pages (each linked report with its state, Publish to a status
  page), Attached incidents and Details. The menu holds Rename, Publish,
  Attach to incident or Detach. Resolving offers to resolve the linked
  reports with a message readers see.
- **Status page detail**: tabs Reports (with drafts, announced maintenance
  and Announce maintenance), Components, Subscribers and Settings (Page,
  Appearance, Custom domain, Subscriptions).
- **Report detail**: the update stream, Post update, the affected
  components, the linked incidents.
- **Public page**: logo and title, Subscribe, the status banner naming what
  is wrong, open reports and maintenance as cards (maintenance with when it
  runs), components with 90 days of bars from reports, past incidents of
  14 days, history and a permalink per report; times in the page's zone.

## Decisions

- Two objects, not one public incident: responders talk freely on the
  incident and customers read curated reports, linked many to many.
- Attach for grouping rather than one report for several incidents: the
  team works and writes up one outage, and one-open-incident-per-check
  stays true.
- A component's status from reports only, so a red dot is always something
  a person (or the automation they chose) said.
- The logo stored rather than linked, for readers' privacy and so the page
  never shows mixed content.
- Announcing maintenance is separate from the window, so the window's model,
  which the alerts work owns, needs no change.
