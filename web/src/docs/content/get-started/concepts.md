---
summary: Organizations, projects, checks and runs, locations, incidents and roles, and how they fit together.
---

## Organization

The tenant: its members and their roles, billing, single sign-on, API keys, alert channels, status pages and private locations. Most people belong to one; a consultant may belong to several and switch between them.

## Project

One product's or team's monitoring, owned together. Every check, run, incident, suite and browser session belongs to exactly one project, and its slug is in the address of every page about it, as `storefront` is in `/acme/storefront/checks`. Projects can be archived, which stops everything in them and keeps their history, and deleted, which can be undone for 30 days.

## Checks and runs

A **check** is something to watch and how: its kind, its target, its assertions, how often it runs and from where. Each time it runs makes a **run**, with its verdict (passed, degraded or failed), its timing, and its evidence: the request and response, or for a browser, the steps, screenshots, a trace and the network log.

A check runs at each of its locations in turn or at all of them at once. A run ferricheck could not judge (the location lost its runner, say) is retried elsewhere rather than counted against the check.

## Locations and runners

A **location** is where checks run from. Shared locations are run for every organization; a private location is yours, inside your own network, so checks reach what the internet cannot. Each location has one or more **runners**, processes that connect out to ferricheck and take work; nothing needs to reach into your network.

A **tunnel** is the lighter way into a private network: an agent inside it forwards the connections a check makes, while the check itself runs at a shared location.

## Incidents and alerts

A check that keeps failing opens an **incident**, which stays open until the check passes again or someone resolves it. **Alert routes** decide which incidents go to which **channels** (Slack, Teams, Discord, PagerDuty, Jira, email, webhooks and more) or **escalation policies**, which page people in turn until someone acknowledges. Incidents can be published on a **status page** for your customers.

## Variables and secrets

Checks read **variables** by name: plain values such as a base URL, and **secrets** such as a password, which are encrypted and sent only to the run that reads them. A project's **environments** (production, staging) let one check read different values in each.

## Roles

Every person has an organization role:

| Role   | What it allows                                                         |
| ------ | ---------------------------------------------------------------------- |
| Owner  | Everything, including billing, owners and deleting the organization.   |
| Admin  | Everything in the organization, and admin of every project.            |
| Member | Work in projects; may create projects unless an admin turned that off. |
| Viewer | Read every project open to the organization.                           |
| Guest  | Only the projects they are added to.                                   |

Inside a project, a person is its admin (settings, access, values, deleting it), a member (checks, suites, sessions, incidents) or a viewer. A project's default access says what everyone in the organization gets there; "Only people added" makes it private. API keys and agents hold roles and scopes the same way.
