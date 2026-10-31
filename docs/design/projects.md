# Projects

How ferricheck models projects, who reaches each one and with what role,
and what each screen shows of it. `DESIGN.md` holds the components;
`ARCHITECTURE.md` (Tenancy and auth) holds how a request is checked. This
document is the product design the two serve, built in five phases: the
access model, the project in the path, projects as the navigation, the
project's lifecycle, and what a project inherits from the organization
with the aggregates across projects; and then private locations granted to
projects.

## What a project is

A project is one team's or one product's monitoring, owned together: the
checks and suites that watch it, what they run with, who may change them,
and where their alerts go. Every check, run, incident, suite, session and
draft belongs to exactly one project. An organization is the tenant
around projects: people, billing, identity, shared infrastructure and the
public face.

| Thing | Level | Reason |
| --- | --- | --- |
| Checks, their runs and history | Project | What a team owns; a run is evidence about one check. |
| Incidents | Project | About a check, or opened by hand about a project's service. The organization's inbox aggregates them, because on-call reads across projects. |
| Suites, suite runs, tests | Project | A repository deploys into one project; trust policies grant per project. |
| Sessions, recordings, AI drafts | Project | They start from the project's values, files and tunnels and become its checks. |
| Visual baselines and review | Project | Outputs of the project's checks and suites. |
| Environments, project and environment values | Project | Read only by that project's checks. |
| Browser files, tunnels, CI trust policies | Project | Inputs of the project's checks; a tunnel is one team's way into its network. |
| Alert routes, maintenance windows | Project, plus organization-wide | A team decides who hears about its checks; a route or window for every project is the organization's. |
| Organization values | Organization | Shared defaults every project reads; a project value of the same name wins. |
| Alert channels, escalation policies | Organization | Destinations holding credentials, and people's on-call. |
| Status pages, reports | Organization | A public page and an SLA report often span products. |
| Locations and runners | Organization | Infrastructure run once for every project; a private location runs every project's work or the chosen projects'. |
| Members, invitations, SSO, SCIM, groups, API keys | Organization | People and machines join the organization; project memberships say what they reach. |
| Usage, billing, retention, audit | Organization | One contract; every audit entry names its project. |

## Access: one model

Every principal (a person's membership, an identity-provider group, an
API key) has an **organization role** and any number of **project
memberships**.

- Organization roles: **owner** (billing, owners, deleting the
  organization), **admin** (everything organization-wide, and admin of
  every project), **member**, **viewer**, **guest**.
- Project roles: **admin** (the project's settings, access, values,
  environments, browser files, tunnels, CI trust, visual settings, and
  deleting it), **member** (checks, suites, sessions, drafts, recordings,
  running, muting, incidents, reviewing screenshots), **viewer** (reads).
- Each project has a **default access** for the organization: none,
  viewer, member or admin. "Private" is default access none. A project
  made before default access existed has member, which is what every
  unrestricted member had.
- A principal's role in a project is the highest of:
  1. admin, if its organization role is owner or admin;
  2. the project's default access, capped by its organization role
     (member: no cap; viewer: viewer at most; guest: nothing);
  3. each membership it holds directly or through a group.

One rule for everyone. Roles cap default access and not memberships: an
organization viewer (an auditor) reads every open project without being
added to each, a guest (a contractor) reaches nothing it was not given,
and either can be given more in one project. A suspended membership
reaches nothing.

Groups are named as the provider names them (the groups claim's value or
a SCIM group's display name), so a group can be made a member of a
project before anyone in it signs in. Whether a person is in a group is
what the provider last said: the groups their last sign-in reported and
the SCIM groups they are in. Group roles in organization settings now set
the organization role only; with none matching, a person one of whose
groups is a member of a project becomes a guest.

API keys are principals like people. A key made with a role holds the
scopes of the most it holds anywhere, so a guest key admin of one project
does an admin's work there. Explicit scopes narrow a key further, wherever
its role reaches. A CI token exchanged under a trust policy is a guest
holding the policy's project with what the policy's scopes amount to. An
MCP agent acts as the person who authorized it, within the scopes granted.

### Who does what

- **Creating projects**: organization admins always; members too while
  the organization's "Members can create projects" is on (the default). A
  person who creates a project becomes its admin through a membership, so
  a demotion later leaves them admin of what they made.
- **Managing a project's access**: its admins, for principals already in
  the organization, any role up to admin. Inviting someone new stays with
  organization admins, and an invitation can carry project memberships the
  invitee holds once they accept.
- **Archiving, deleting and restoring a project**: its admins, which
  includes the organization's owners and admins. A delete is restorable
  for 30 days; the last project can go too.
- **Moving checks between projects**: whoever is a member (`checks.edit`)
  of both.
- **Leaving the organization**: any person, on their account page; its
  only owner is refused until someone else is made owner.
- **API keys**: made in organization settings with any role, scopes and
  memberships, or from a project's Access cards, which makes a guest key
  holding that project alone. Revoking is in organization settings.
- **Sessions and recordings** are driven and ended by whoever started them
  and the project's admins, among those who may run sessions (or, for a
  recording, edit checks) there; each one says so in `drivable`.

### Rights come from the API

Handlers ask for an action, never a role: `allow(ProjectAction)` on the
`ProjectAccess` of a project route, `require(OrgAction)` across the
organization. Each
action names the role and the scope it needs, and the `can` lists come
from the same table, so the web offers exactly what the handlers allow.
`identity.rs` `can_matches_what_every_project_route_allows` proves it for
every project role over every project route the API documents.

| Project action | Role | Scope |
| --- | --- | --- |
| `checks.edit` | member | `checks:write` |
| `checks.run` | member | `runs:trigger` |
| `incidents.respond` | member | `incidents:write` |
| `suites.run` | member | `suites:run` |
| `sessions.run` | member | `sessions:run` |
| `visual.review` | member | `visual:approve` |
| `values.edit` | admin | `secrets:write` |
| `tunnels.edit` | admin | `tunnels:write` |
| `alerts.edit` (the project's alert routes and maintenance windows) | admin | `alerting:write` |
| `project.edit` | admin | `admin` |
| `project.archive` (and bringing it back) | admin | `admin` |
| `access.edit` | admin | `admin` |
| `project.delete` | admin | `admin` |
| `audit.read` (the project's audit log) | admin | `admin` |

| Organization action | Role | Scope |
| --- | --- | --- |
| `projects.create` | member, or admin when members may not | `admin` |
| `organization.edit` | admin | `admin` |
| `organization.delete`, `owners.manage`, `billing.manage` | owner | `admin` |
| `members.manage`, `keys.manage`, `sso.manage`, `locations.manage`, `audit.read` | admin | `admin` |
| `values.edit` (organization values) | admin | `secrets:write` |
| `channels.edit`, `status_pages.edit` | admin | `alerting:write`, `status_pages:write` |
| `alerts.edit` (organization-wide routes and maintenance, escalation) | admin | `alerting:write` |
| `notices.post` | member | `status_pages:write` |

An incident no check raised is opened in a project, with
`incidents.respond` there, like every other incident. What belongs to the
organization and no project (a status page) reaches everyone but guests.
Guests still read the organization-wide settings project work refers to
(locations, members, channel names, and the organization's routes and
windows their projects inherit) and change none of them.

## Screens

### Project settings

A project's settings are at `/$org/$project/settings/...`, a page of the
project with its own menu beside the settings column; the sidebar stays,
with Settings current (DESIGN.md, Settings page):

- **General**: name, slug with the slugs it had before (each with
  Release), description, visual comparison settings, and Archive or
  delete.
- **Access**: the cards below.
- **Audit log**: the organization's log, its entries about this project,
  for the project's admins, with an export of its own.
- **CI** (trust policies).

What the project works with day to day is in the sidebar, not its
settings (DESIGN.md, Section page):

- **Alerts**: Routes, the project's alert routes (every check, its checks
  with a tag, or one check), changed by its admins, then "From Acme": the
  organization's routes, which cover every project, read-only and linked to
  the organization's Alerts. A route a deploy file declares says "Managed
  by deploy". Channels and Escalation policies are the organization's,
  read-only here.
- **Variables**: Variables and Secrets, the project's values (each for
  every environment or one) then the organization's shared values
  read-only, "Overridden here" on a name the project sets; Environments;
  Files (storage states and HAR archives).
- **Usage**: the project's share of the organization's usage this month.

Locations and Tunnels are sections of the project too, not settings. Its
Locations lists, read-only, the private locations that run the project's
work and the shared ones, each linked to its page, a limited one saying
whether it was chosen for this project alone or with others.

Nothing about one project lives in organization settings. Access reads:

```
Storefront                                          [Tunnels]
4 checks · storefront
+--------------------------------------------------------------------+
| Default access                                                     |
| What everyone in Acme gets here unless given more.                 |
| [Members]  [Viewers]  [Admins]  [Only people added]                |
|--------------------------------------------------------------------|
|                                                            [Save]  |
+--------------------------------------------------------------------+
+--------------------------------------------------------------------+
| People and groups                                   [+ Add people] |
|--------------------------------------------------------------------|
| Salama Ashoush       Admin     Organization owner    Admin v    x  |
| Ben Example          Member    Default access        None          |
| Cy Example           Viewer    Guest, member here    Viewer v   x  |
| storefront-devs      Member    Identity-provider ... Member v   x  |
|--------------------------------------------------------------------|
| 3 people and 1 group. Everyone else in Acme: Member.               |
+--------------------------------------------------------------------+
+--------------------------------------------------------------------+
| API keys                                               [New key]   |
| ci-storefront fck_ab…  Member  This project only   Member v     x  |
+--------------------------------------------------------------------+
```

- Default access is a radio-card choice saved from the card's footer.
- People and groups lists whoever reaches the project or holds a
  membership in it, with their role here, why ("Organization owner",
  "Default access", "Member here", "Through group storefront-devs") and
  their own membership, which the project's admins change or remove in
  place. Add people picks a person already in the organization, or names
  a group, and a role.
- API keys shows to the project's admins only: keys that reach the
  project, their role here and why. New key makes a guest key holding this
  project, its token shown once.
- Everyone who reaches the project reads the cards; only its admins
  change them.

### Archived, deleted and renamed projects

```
Legacy checkout / Checks                                   (top bar)
[archive] Archived by Salama Ashoush on Oct 31, 2026.
          Its history stays; nothing in it runs or changes.  [Restore]
Checks
...
```

- **Archived**: every page of the project keeps its content and reads
  only, because the API's `can` for an archived project holds only
  `project.archive`, `project.delete` and `audit.read`; every button that
  reads `can` disappears with no page of its own deciding. A strip under
  the top bar on each of its pages names who archived it and when, with
  Restore for those holding `project.archive`. General says "Restore the
  project to change this." where it would say only admins may.
- **Archive or delete** closes General. Archive is a ConfirmDialog saying
  what stops; Delete project is a ConfirmDialog listing what goes, from
  `GET .../impact` (checks with their runs and incidents, suites,
  sessions and recordings, drafts, environments, values, tunnels, browser
  files, baselines, the status page components that disappear, and the
  people and keys left with no project), with the slug typed to confirm.
  A deleted project's admins land on Projects, Recently deleted.
- **Projects** filters Active (the default), Archived and Recently
  deleted, each with its count. Recently deleted lists the projects the
  caller may restore, who deleted each and when, the days left before the
  purge, and Restore; one whose slug was taken meanwhile restores through
  a dialog asking for another.
- **Archived projects are retired**: the switcher's lists and Recent
  leave them out and its search finds them, marked Archived; the
  Projects page's Active list and health leave them out, and it lists
  them under Archived with an Archived badge after
  the name. Archived is a badge, never a status: the status still says
  what the checks say (paused, as archiving left them).
- **Renamed**: a path naming a slug the project had before redirects to
  the same page under its slug now. Slug on General lists the previous
  slugs with when each was replaced and Release.
- **Deploy-managed checks** carry the "Managed by deploy" badge beside
  their name in every list of checks, as routes and windows do.
- **Moving checks**: "Move…" in the checks list's selection bar and "Move
  to project…" in a check's menu open one FormDialog: the target (projects
  where the caller holds `checks.edit`), each environment the checks run
  in mapped to one of the target's (the same name by default, or none), a
  tunnel of the target for the checks going through one, and the dry
  run's verdict on each check, re-asked on every change. Move stays off
  while any check is refused. A check moved from its own page lands on
  its page in the new project.

### Members and invitations

The Members page shows each person's organization role (the five roles)
and, as a badge, the projects they are a member of. A guest with none says
"No projects". Invite member takes an email, an organization role and
optional project memberships, each ticked with a role; a guest invited
reaches those projects and nothing else.

### API keys

Create an API key takes an organization role (admin, member, viewer,
guest), optional project memberships, and either every scope those hold or
only some.

### What a project inherits, and the aggregates

```
Storefront / Settings / Routes
Routes
+--------------------------------------------------------------------+
| Storefront's routes                                  [+ Add route] |
| Sends to                         For                  When         |
| Storefront team                  Tagged checkout      Opened, ...  |
| Escalation: Primary  [Managed by deploy]  Every check  Opened ...  |
+--------------------------------------------------------------------+
+--------------------------------------------------------------------+
| From Acme                                                          |
| Operations                       Every project's checks  Opened    |
|--------------------------------------------------------------------|
| Read-only here. Change them in Acme's Alerts.                      |
+--------------------------------------------------------------------+
```

- **Routes and maintenance windows** belong to a project or to the
  organization. A project's cover its checks: every one, those carrying a
  tag, or (a route) one check or (a window) the checks it names. The
  organization's cover every project's checks, or those carrying a tag in
  any project; naming one check is its project's business. A project's
  Routes page and its Maintenance page list its own, then the
  organization's under "From Acme", read-only, linked to where they
  change. The alerting engine pages an incident's project's routes and the
  organization's; a run is in maintenance under its project's windows or
  the organization's.
- **The incidents inbox** (`/$org/incidents`) lists the incidents of every
  project the person reaches, with a Project facet; each row opens the
  incident in its project. Open incident there asks which project (those
  where the person holds `incidents.respond`), since an incident is always
  a project's.
- **Reports** have a Project facet, and a project's overview links to its
  own report ("SLA report").
- **The audit log**: every entry about a project names it. The
  organization's log has a Project column and facet; a project's Audit log
  is the same log filtered to it.
- **The deploy file** declares the project's routes (`[[alerts.route]]`)
  and windows (`[[maintenance]]`) beside its checks, each with a key, and
  `export` writes them back.

### The project in the URL

Every page of a project is under `/$org/$project/...` by the project's
slug: overview, checks, runs, incidents, maintenance, suites, sessions
(recordings and AI drafts' explorations among them), AI drafts, tunnels,
locations, status pages, reports and settings. Each section also has an
organization page at `/$org/...` (`/$org/checks`, `/$org/runs`, …) listing
every project the person reaches, with a Project column and facet; its
rows open the object at its project's URL, where detail pages live. The
organization's own pages are its Projects page (`/$org`), its locations,
status pages and settings; the account is the person's, at `/account`.
The section names are reserved and no project slug may take them
(`RESERVED_SLUGS`, `projects_slug_reserved`). A slug the caller's projects
do not include is not found, as is an object id named under a project it
is not in.

The project switcher sits in the top bar (DESIGN.md, App shell): "All
projects" at organization level, the project with its status inside one.
Its popover searches, lists Recent (the last three the person opened,
kept on the account) and every live project with its status dot, finds an
archived one only when searched for, and ends with Create project.
Selecting keeps the section: a list stays the list, a detail page lands on
its section's list, a settings page stays the same settings page, and All
projects goes to the organization level of the same section. The
sidebar is the same list at both levels; only its first entry switches
between Projects and Overview. Signing in lands on the last page open (a
cookie naming the person and the page; another person signing in on the
same browser lands on their own first organization).

### Navigation

- **Projects** (`/$org`, the organization's home): the projects as cards
  or a list (`?view=list`), worst first, each with its status, checks
  passing out of total, open incidents, latest suite run and the caller's
  role; Active, Archived and Recently deleted; search. Beside them the
  health of the projects and the open incidents across them.
- **A project's overview** at `/$org/$project` (DESIGN.md, Dashboard),
  with its empty state.
- **Creating a project** is a dialog (name, slug derived and editable,
  description, default access) opened from the switcher, the Projects
  page, the Create menu and the command menu, for whoever holds
  `projects.create`. A slug a visible project holds steps to the next free
  one as it is derived; one only a private project holds is refused naming
  the next free one. It lands on the new project's overview.
- **Onboarding** names the organization, then its first project
  (`/onboarding/$org`, name and editable slug, required), and lands on the
  project overview's quick start. An organization has no project until
  then; nothing is made for it.
- **Objects that move**: `/$org/go/$kind/$id` asks `GET /resolve` and
  redirects to the object's page under its project. A project page whose
  object is not found under the project in its path asks the same and
  redirects to the same page under the object's project, when the person
  reaches it. Notifications, digests and CLI output print project URLs.

### Rights in the web

Every button, menu item and card reads `can`: Run now and Edit on a check
need `checks.run` and `checks.edit` in its project; the Create menu offers
what the caller may make and shows not at all when that is nothing; the
project page's values need `values.edit`, its visual settings and CI
trust `project.edit`; tunnels `tunnels.edit`; screenshot review
`visual.review`; a suite run's Cancel `suites.run`; organization settings
their organization action. A create form makes its object in the page's
project. Live `access.updated` events refresh every query of the
organization, since any list may hold more or less.

## API

Everything a project holds is under `/api/v1/orgs/{org}/projects/{project}`,
where `{project}` is the slug or the id: checks (with run, mute, versions,
test, bulk, duplicate, stats, vitals, metrics, tests), runs and their
artifacts, incidents, batches, jobs, deploy and export, environments,
variables, secrets, browser files, tunnels and their keys, trust
policies, suite runs and tests, sessions, recordings, drafts, visual
comparisons, review, baselines, merge and settings, maintenance windows,
members, project API keys and the project's audit log. There are no
other paths to them and no `projectId` in a body or query string.

- A `ProjectAccess` extractor resolves `{org}` and `{project}`, works out
  the caller's role by the rule above and refuses scopes as `OrgAccess`
  does. A project the caller does not reach is 404. Handlers query
  `WHERE project_id = $1` with the path's project, so another project's
  object id is 404 as well, read or written; `identity.rs`
  `another_projects_object_is_not_found_under_this_one` walks every kind.
- Organization paths hold what is organization-level: members,
  invitations, keys, groups, SSO, SCIM, locations and runners (with a
  runner's recent runs across the projects the caller reaches), channels,
  alert routes, escalation, status pages, organization values,
  organization-wide maintenance windows, usage, billing, data, audit.
  `GET /overview` and `GET /incidents` (the inbox) take `?project=` to
  narrow to one project; `GET /reports/sla` takes it too.
- `GET /projects/{project}/locations` answers the locations the project may
  use (the shared ones, and the organization's that run every project or
  were granted to it). A location's grant is the organization's:
  `GET|PUT /orgs/{org}/locations/{id}/grant`, for its admins
  (`locations.manage`), and `grant` on every location.
- `GET /orgs/{org}/resolve?kind=&id=` answers an object's `projectId` and
  `projectSlug` (kinds: check, run, incident, suite_run, test, session,
  recording, draft, tunnel), 404 for one the caller does not reach. The
  web's `/go` links and moved-object redirects use it.
- Objects in a project carry `projectId` and `projectSlug`. A project
  carries `id`, `slug`, `name`, `description`, `defaultAccess`, the
  caller's `role` and `can`, `status`, `counts` (checks, failing, degraded
  and paused checks, open incidents, suites and failing suites,
  environments, tunnels), the caller's `visitedAt`, its web `url`,
  `createdBy`, `createdAt` and `updatedAt`.
- `status` is computed by the server from the counts, worst first:
  **failing** (an enabled check failing, or a suite whose latest finished
  run on the project's default branch failed), **degraded** (an enabled
  check degraded, or an incident open), **empty** (no check and no suite
  run on the default branch), **paused** (every check paused and no suite),
  else **passing**. The default branch is the visual comparison branch.
  A suite is a source with a finished run there.
- A project also carries `aliases` (each previous slug and when it was
  replaced), `archivedAt` and `archivedBy`.
- `PUT /projects/{project}/visit` records that the person opened it now;
  a key has no person and is refused. `GET /overview` answers
  `suiteRuns`, the default-branch runs of the last 30 days and how many
  passed. `PATCH /projects/{project}` takes any of
  `name`, `slug`, `description`, `defaultAccess`.
- `{project}` in a path may be a slug the project had before and still
  holds: the request goes ahead, and the answer carries
  `ferricheck-warning: project shop is now storefront; update
  ferricheck.toml`, which the CLI prints once on stderr. A deleted
  project is not found under any name.
- `POST .../archive` and `POST .../unarchive` (`project.archive`). In an
  archived project every other change answers 409 "project storefront is
  archived", deploys and runs included; its tunnels' agents are dropped
  and refused, and its CI trust policies neither exchange tokens nor keep
  tokens already exchanged working.
- `DELETE /projects/{project}` (`project.delete`) answers the
  `DeletedProject` (`purgeAt`, `slugTaken`); `GET .../impact` answers what
  it takes. `GET /orgs/{org}/deleted-projects` lists the ones the caller
  may restore, and `POST /orgs/{org}/deleted-projects/{id}/restore`
  (`{ slug? }`) restores one, refusing a taken slug with a 409 on `slug`.
- `DELETE .../slugs/{slug}` (`project.edit`) releases a previous slug.
- `POST .../checks/move { checks, to, environments, tunnel, dryRun }`
  answers a `MovePlan`: per check `moves`, `warns` (with `warnings`) or
  `refused` (with why), and `notes` for the set. Without `dryRun` it moves
  every check or, when one is refused, none (422 naming each).
- `POST /orgs/{org}/leave`: a person leaves the organization; a key is
  refused, and so is the only owner (409).
- `GET /orgs/{org}/projects/{project}/members` answers people, groups and
  keys with their standing; `PUT` with one of `userId`, `groupName` or
  `keyId` and a `role` sets a membership; `DELETE .../members/{member}`
  removes one. `POST .../api-keys` makes a guest key for the project alone.
- A project's maintenance list holds its own windows and then the
  organization's, which cover it too; it changes only its own. Its alert
  routes are the same: `GET|POST .../projects/{project}/alert-routes` and
  `GET|PUT|DELETE .../alert-routes/{id}` (`alerts.edit` in the project),
  listing its own and then the organization's (`projectId` null). The
  organization's routes and windows are at `/orgs/{org}/alert-routes` and
  `/orgs/{org}/maintenance`, for the organization's admins. A route names a
  channel or an escalation policy of the organization, `checkId` only in a
  project and never beside `tags`; a window names `checkIds` only in a
  project. Each carries `key`, set on one a deploy file declares. Another
  project's id under this one, and the organization's under a project, is
  404; a delete of nothing is 404 too.
- `GET /incidents`, `GET /reports/sla` (and `.csv`) and `GET /audit` (and
  its export) take `project`, repeated for more than one, each a slug or id
  the caller reaches (404 otherwise); without it they cover every project
  the caller reaches.
- `GET /orgs/{org}` carries the caller's `role`, `can` and the
  organization's `membersCreateProjects`. Members, invitations and keys
  carry `projects`, each a `projectId` and a `role`.
- Events: every event carries `projectId`, or none for an organization
  event, and the stream shows a subscriber only those of projects it
  reaches. `project.updated` on every project write (visual settings
  included), `access.updated` on a membership, default access or member
  role change, `alerting.updated` on a route or window write (an
  organization's reaching every subscriber).
- Unchanged: the runner protocol (`/runner/v1/*`), the tunnel socket,
  heartbeat pings, public status pages and the CI token exchange.

### CLI, deploy file, MCP

- Every project command finds its project from `--project`, then
  `FERRICHECK_PROJECT`, then `project` in `ferricheck.toml`; with none, it
  fails naming the projects the credentials reach. Commands that read a
  deploy file take the file's `project`, which is required, and refuse a
  `--project` or `FERRICHECK_PROJECT` that names another.
- `ferricheck projects list|show|create|rename|archive|unarchive|delete|restore`;
  output names the project and prints project URLs
  (`/acme/storefront/checks/...`). `list` shows Archived as the status of
  an archived project and `list --deleted` the projects the credentials
  may restore. `delete` prints the impact and changes nothing without
  `--yes` (exit 2, the plan under `--output json`). `restore` takes a
  slug or id and `--slug` for one whose slug was taken.
- Every command prints the control plane's `ferricheck-warning` once, on
  stderr, so a pipeline naming an old slug keeps working and says so.
- Every MCP tool about a project's objects takes `project`, a slug, and
  nothing else to name it. `list_projects` answers each project's role and
  counts; `get_project` answers one; `move_checks` takes `dry_run` and
  answers the move's plan. `list_alert_routes`, `create_alert_route`,
  `update_alert_route`, `delete_alert_route` and the same four for
  maintenance windows work on a project's (the lists include the
  organization's, inherited); a route names its channel or policy by name
  or id. `list_org_incidents` reads the inbox, optionally for some
  projects. A tool whose request named a project by a slug it had before
  ends its answer with the control plane's warning.
- `ferricheck routes list|add|remove` and `ferricheck maintenance
  list|add|remove` work on a project's, listing the organization's beside
  them; `ferricheck incidents list` reads the inbox, `--project` repeated
  for a facet.
- **The deploy file** holds the project's routes and windows:

  ```toml
  [[alerts.route]]
  key = "on-call"
  policy = "Primary on call"
  tags = ["checkout"]
  remindMinutes = 30

  [[maintenance]]
  key = "weekly-deploy"
  name = "Weekly deploy"
  startsAt = 2026-11-03T22:00:00Z
  endsAt = 2026-11-03T22:30:00Z
  recurrence = "weekly"
  timezone = "Europe/Berlin"
  ```

  A deploy creates or updates the project's route or window of each key
  and, unless `--no-prune`, removes its keyed ones the file leaves out;
  routes and windows made in the web app have no key and stay. Channels
  and policies are named as the organization names them (a name two share
  is refused). Changing any needs `alerts.edit`, a project admin. The
  answer adds `routes` and `maintenance`, each `created`, `updated`,
  `unchanged`, `deleted` by key. `export` writes the project's keyed ones
  and gives a key to each made in the web app that a file can declare.

## Schema

- `projects.default_access`; `organizations.members_create_projects`.
- `project_members (project_id, user_id | group_name | key_id, role)`,
  exactly one principal per row, with foreign keys that take a member's or
  key's memberships with it.
- `invitation_projects (invitation_id, project_id, role)`.
- `memberships.role`, `invitations.role`, `api_keys.role`,
  `group_roles.role` and `sso_connections.default_role` take `guest`.
- Migration 0038 moved today's data into the model: a restricted member
  became a guest holding its `member_projects`; a key limited to projects a
  guest key holding its role in each (a deleted project's id dropped); a
  group's project role a group membership. `member_projects`,
  `memberships.restricted`, `api_keys.project_ids` and
  `group_roles.project_id` are gone. `identity.rs`
  `restrictions_migrate_into_memberships` proves the access before and
  after is the same.
- Migration 0040 adds `project_visits (user_id, project_id, visited_at)`,
  one row per person and project, dropped with either.
- Migration 0039 put the project in the path: `projects.description`,
  `created_by` and `updated_at`; slugs that are the organization's page
  names (`settings`, `incidents`, `reports`, `status-pages`, `maintenance`,
  `projects`, `new`, `account`, `admin`, `go`) or read as a UUID are
  refused, and existing ones moved to `<slug>-project`;
  `incidents.project_id` is required, from the check, or the
  organization's first project for one opened by hand;
  `maintenance_windows.project_id` (none for the organization's) and
  `every_check`, with named checks in `maintenance_window_checks` whose
  foreign keys drop a deleted check from its windows; `audit_log.project_id`
  without a foreign key, so a deleted project's entries stay attributable.
  `alerting.rs` `windows_and_incidents_migrate_into_projects` proves the
  windows and incidents move as described.

- Migration 0042 gives routes and windows their owner: `alert_routes`
  scope is `project_id` (none for the organization's) with `check_id`
  only beside a project and never with tags, and foreign keys `(org_id,
  project_id)` to projects and `(project_id, check_id)` to checks;
  `maintenance_window_checks.project_id`, with foreign keys to the window
  in that project and the check in it, so an organization window names no
  check and a check moving to another project must leave this one's
  windows and routes first; `key` on both, unique in a project and only on
  a project's; `alert_routes.created_at`. An organization route for one
  check became that check's project's; an organization window naming
  checks split into a window per project it named (the organization's
  keeping its tags, or going when it had none). Audit entries naming a
  project only in their data got their `project_id`. `alerting.rs`
  `windows_and_routes_naming_checks_move_to_their_projects` proves it.

- Migration 0041 adds `projects.archived_at`, `deleted_at` and who did
  each (`archived_by_user` or `_key`, `deleted_by_user` or `_key`, as a
  muted check names its muter); `checks.paused_with_project`, set on the
  checks archiving or deleting paused; and `project_slugs (org_id,
  project_id, slug, created_at, replaced_at, freed_at)`, every slug a
  project answers to, its own (`replaced_at` none) and its previous ones,
  unique per organization among those not freed by a delete. It replaced
  the unique slug on `projects`, so a deleted project keeps the slug it
  comes back under.

- Migration 0043 adds a location's grant: `locations.all_projects`
  (true for a shared one, by a check constraint) and `location_projects
  (location_id, org_id, project_id)`, whose foreign keys keep the location
  and the project in one organization and go with either; and the
  function `location_grants(location, project)`, the one definition the
  claim, the sweep and every list use. It also gives `jobs` a
  `project_id`, from the check, suite run, session, draft or payload that
  carried it before (a test older than projects naming none went to the
  organization's first project), with foreign keys to the project and,
  `ON UPDATE CASCADE`, to `(project_id, check_id)` of the check, so a
  check's jobs follow it to another project; `job_project()` and the
  payload's `projectId` are gone.

## Lifecycle

- **Archive** pauses every enabled check, marking it
  `paused_with_project`, drops schedules and heartbeat deadlines, cancels
  queued and running jobs (checks, tests, drafts), ends open browser
  sessions, cancels running suite runs, and drops the tunnels' agents.
  Unarchive resumes exactly the marked checks, scheduled afresh within
  seconds. The scheduler and the heartbeat sweep also skip checks of an
  archived or deleted project, so an edit racing the archive still runs
  nothing.
- **Delete** stops the project the same way (unless archived already),
  marks it deleted and frees its slugs. Reach leaves deleted projects out
  for everyone, owners and admins included (their reach names the live
  projects while any deleted one waits), so every list, aggregate, event
  and URL drops it at once; public status pages hide its components, and
  saving a page's layout meanwhile keeps them where they were, so they
  come back with the project.
- **Restore** brings back the slugs no project took meanwhile; its own
  taken, it needs another. A project archived when deleted comes back
  archived; otherwise its paused checks resume.
- **Purge**: the purge loop, each minute, claims a project deleted more
  than 30 days ago `FOR UPDATE SKIP LOCKED`, deletes the storage prefixes
  of its checks, suite runs and tests, then the rows of its runs and
  test results (partitioned, so without foreign keys), its trial jobs and
  the project, whose foreign keys take everything else. Storage that
  fails keeps the project for the next pass. Shipped files and screenshots
  are the organization's by digest and go once nothing names them.
- **Move** validates each check against the target: a deploy key, a
  browser file the target lacks, a location that does not run the
  target's work, or a tunnel with none named in the target refuses it; an environment with no match, values the target
  does not define, and maintenance windows of this project naming it are
  warnings. It moves the check with its incidents, tests, baselines and
  comparisons (runs, stats and status page components hang off the check)
  in one transaction, records a version, and writes the audit entry in
  both projects.

## Decisions

The owner decided, as the proposal recommended: the five organization and
three project roles with a default access; one rule; one table of
principals; members creating projects by default; project admins managing
access and deleting projects; rights from the API.

Left open by the proposal, and decided here:

- **What a guest reads organization-wide.** Locations, members, channel
  names and the like stay readable to guests, as they were to restricted
  members, because project work refers to them (a check form picks
  locations, an incident names its assignee). Everything a project holds
  stays behind its reach.
- **Organization-wide objects for members.** A member who reaches only
  some projects (private ones exist now) still sees incidents no check
  raised and every status page; only guests do not.
- **Group membership is live.** A group's project membership applies on
  every request to whoever the provider last reported in it, rather than
  being copied into each person at sign-in as group roles were.
- **Invitation memberships are rows**, `invitation_projects` with foreign
  keys, rather than a JSON column, so a deleted project drops out of a
  pending invitation.
- **A key's role and scopes combine.** A key may be made with both, so a
  scoped key can also be a guest; without a role it takes what its scopes
  amount to, as before.
- **Unsaved tests name a project.** A test that named none read only the
  organization's values, which every project's checks read too, so it
  gave nothing a project member lacks; requiring the project removed the
  last organization-wide trial.
- **Driving sessions** stays per session (whoever started it, or a project
  admin) and is answered on each session as `drivable`, since `can` is per
  project.

Left open for the project in the path, and decided in phase 2:

- **The web moved with the API.** Without organization-wide lists of
  checks, runs, suites or sessions, the old pages could not work, so phase
  2 moved them and added the plain switcher; phase 3 keeps the real
  navigation work.
- **A window's checks are rows, and "every check" is a column.** With the
  ids in a join table, a window whose checks were all deleted would read
  as covering everything; `every_check` keeps it covering nothing.
- **Project windows are a project admin's**, through `alerts.edit` in the
  project, matching what organization-wide windows need of the
  organization.
- **Manual incidents before this phase** went to the organization's first
  project, the one every organization started with.
- **Batches name their checks or say `all`.** An empty selection used to
  mean every check; it is refused now, so a filter that matched nothing
  never runs the whole project.
- **Moving a check between projects is gone until phase 4**: its
  `projectId` left the check body with every other one, and phase 4's move
  is its own request.
- **The audit log names the project** of every entry it can, and a
  project's admins read its entries at `/projects/{project}/audit`.

Left open for navigation, and decided in phase 3:

- **Project status** follows the counts in the order above. An open
  incident makes a project degraded even with every check passing,
  because someone still has to look; the default branch for suites is the
  project's visual comparison branch, the one branch the project names.
- **Recent is kept on the server** (`project_visits`), not in the browser,
  so it follows a person to every device; the last page open is a cookie,
  since it is about one browser and must be read while rendering on the
  server.
- **One sidebar for both levels**: the organization's home is the
  Projects page, its first entry, which reads Overview inside a project;
  the project switcher in the top bar chooses the level.
- **Project routes stayed organization routes** until phase 5, which made
  them the project's.
- **No one removes themselves from the Members page**: removing a member
  is a members admin's, and the API refuses it for one's own membership;
  leaving is its own request (phase 4).
- **A project's audit log exports** on its own path, as the organization's
  does.
- **The last project can be deleted** now that a delete is restorable,
  and an organization starts with none anyway.

Left open by the proposal for the lifecycle, and decided in phase 4:

- **Archiving is its own action**, `project.archive`, an admin's like
  deleting: it is the reversible way to stop a project, and a key needs
  `admin` for it as for every project-level setting.
- **Read-only comes from `can`**: an archived project's `can` keeps only
  what stays possible, and the API refuses the rest with 409, so no page
  needs its own archived check, and a handler that forgets is caught by
  the same `allow` call every handler already makes.
- **Paused checks are marked, not inferred**: `paused_with_project`
  records which checks archiving paused, so a check someone had paused by
  hand stays paused after unarchive. The scheduler also checks the
  project, which closes the race with an edit in flight.
- **Deleted projects leave the owners' and admins' reach too**, which
  costs their requests one indexed query while a deleted project waits;
  filtering every aggregate by a deleted flag instead would have to be
  remembered in every query.
- **Aliases share one table with the slug in use**, so the database keeps
  a slug and another project's alias from colliding. An alias is reserved
  until released; a deleted project's slugs are freed at once, and those
  still free return on restore.
- **The old slug warns through a response header**, `ferricheck-warning`,
  set wherever a project is resolved, so the deploy, every CLI command and
  any other client see the same words without a field in each answer.
- **Moving checks** maps environments by name with an explicit override
  and needs one tunnel of the target for the checks going through one.
  Values the target lacks are a warning, not a refusal, because the runs
  failing is what the person can see and fix in the target; a missing
  file or tunnel cannot be fixed by a value. A refused check stops the
  whole move rather than moving the others, so a set never splits.
- **Leaving is on the account page**, since it is about the person, not
  the organization's configuration, and every member reaches that page,
  guests included.
- **Archived projects stay out of the switcher's lists and the overview**,
  as retired products, and on Projects under Archived, its search and their
  URLs.

Left open for inheritance and the aggregates, and decided in phase 5:

- **Organization routes and windows narrow by tag, never by check.** Tags
  span projects ("every check tagged critical pages on-call" is the NOC's),
  while a check is one project's, so naming one belongs to its project.
  Routes and windows take the same shape at both levels, and the schema
  holds it.
- **Organization-wide alerting is the organization admins'**: the
  organization's `alerts.edit` moved from member to admin, since a route or
  window there pages or silences every project, and a member now changes
  their project's own where they are its admin. Escalation policies share
  the action.
- **Moving a check removes this project's routes naming it**, as it already
  took the check out of this project's windows, with a warning in the
  plan; the target's admins did not make them.
- **A deploy file narrows routes and windows by tags, not checks.** They
  are the project's, not an environment's, and a check's key names one
  check in each environment, so a file deployed to each environment
  declares the same routes every time. A route for one check stays the web
  app's and export leaves it out.
- **An absent `[alerts]` or `[[maintenance]]` declares none**, as an
  absent check does: a deploy removes the keyed ones, and only a file ever
  made them keyed.
- **Facets go to the API, repeated**: `project` names one project per
  value, and an unreachable one is 404, so a facet never quietly widens.
- **The old-slug warning reaches agents** as a last text block in the
  tool's answer, so the structured result keeps its schema.

Left open for granting locations, and decided after phase 5:

- **The grant is rows, and every project a column**, as maintenance
  windows' checks are, so a location whose chosen projects were all purged
  covers none rather than all. An empty choice is allowed: a location set
  up before anyone runs there.
- **A deleted project keeps its grant row** until the purge, ignored by
  every list and check meanwhile, and a grant set while it is deleted
  changes only live projects' rows, since whoever set it was not shown
  the project. A restore therefore brings back the grant it had. One
  deleted while the location ran every project has no row: limiting the
  location leaves it out on restore, and is refused while its checks would
  come back to it, since nothing may take their location away silently.
- **Narrowing calls off the left-out projects' work**, queued and running:
  the grant is a statement about whose code a network runs, and their
  checks are already off it.
- **A job carries its project** as a column. The claim asks of every due
  job whether its location runs its project, which a function joining five
  tables per row would make the most expensive part of the claim, and the
  derivations it replaces were spread over seven queries.
- **The claim filters, and a sweep settles.** A job a grant forbids is
  never offered and is settled as not run with the reason, so a row
  written past the API (or a check edited at the same moment as a narrowed
  grant) is visible instead of waiting for its deadline. Check writes hold
  their locations `FOR SHARE` and the grant change holds the location `FOR
  UPDATE`, so either sees the other.
- **A slug resolves before the grant applies**: an organization's location
  shadows a shared one of the same slug for every project, and a project
  it does not run is refused it rather than quietly given the shared one.

## Phases

1. **The access model** (built): the rule, `project_members`, guests,
   default access, `role` and `can`, the Access cards, invitations and keys
   with memberships.
2. **The project in the path** (built): project paths (`/projects/{project}`
   by slug or id) for everything project-scoped, events carrying
   `projectId`, incidents and maintenance windows with a project, the
   CLI's project resolution and `ferricheck projects`, MCP tools taking
   `project`, and the web's project pages under `/$org/$project/...` with
   a plain project switcher.
3. **Navigation** (built): the switcher (recent projects, status dots,
   search), organization and project overviews, All projects, the two
   settings menus, onboarding's first project, the command menu, and
   moved-object resolution through `/resolve` and `/$org/go/$kind/$id`.
4. **Lifecycle** (built): archive, soft delete with restore and purge, slug
   aliases, moving checks between projects, leaving an organization.
5. **Inheritance and aggregates** (built): project routes and maintenance
   with inherited organization ones, the incidents inbox with its project
   facet, report facets, the audit log per project, `[alerts]` and
   `[[maintenance]]` in the deploy file, and the CLI and MCP for them.
6. **Locations granted to projects** (built): a location's Projects
   setting, its enforcement wherever work picks a location and in the
   claim, a project's Locations in its settings, `ferricheck locations
   projects`, the grant on MCP's `list_locations`, and the deploy badge in
   lists of checks.
