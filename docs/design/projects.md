# Projects

How ferricheck models projects, who reaches each one and with what role,
and what each screen shows of it. `DESIGN.md` holds the components;
`ARCHITECTURE.md` (Tenancy and auth) holds how a request is checked. This
document is the product design the two serve. It is built in five phases;
the first three (the access model, the project in the path, and projects
as the navigation) are built, and the rest are described as they are meant
to be.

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
| Locations and runners | Organization | Infrastructure run once for every project. |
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
- **Deleting a project**: its admins. The delete itself is unchanged in
  this phase (hard, refused for the last project); phase 4 makes it a
  restorable soft delete.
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
| `alerts.edit` (the project's maintenance windows) | admin | `alerting:write` |
| `project.edit` | admin | `admin` |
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
| `alerts.edit` (routes, escalation, organization-wide maintenance) | member | `alerting:write` |
| `notices.post` | member | `status_pages:write` |

An incident no check raised is opened in a project, with
`incidents.respond` there, like every other incident. What belongs to the
organization and no project (a status page, an organization-wide
maintenance window) reaches everyone but guests. Guests still read the
organization-wide settings project work refers to (locations, members,
channel names) and change none of them.

## Screens

### Project settings

A project's settings are at `/$org/$project/settings/...`, a menu of their
own that takes over the sidebar (DESIGN.md, Settings swap):

- **General**: name, slug, description, visual comparison settings, and
  deleting the project.
- **Access**: the cards below.
- **Audit log**: the organization's log, its entries about this project,
  for the project's admins, with an export of its own.
- **Environments**: each environment and its values.
- **Variables and secrets**: the project's values, then the organization's
  shared values read-only, "Overridden here" on a name the project sets.
- **Browser files**, **Tunnels** and **CI** (trust policies).
- **Routes**: the alert routes for the project or one of its checks, then
  the organization's routes for every project, read-only and linked to
  organization settings.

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

### The project in the URL

Every project page is under `/$org/$project/...` by the project's slug:
overview, checks, runs, incidents, maintenance, suites, sessions,
recordings and AI drafts, each with today's list and detail pages. The
organization's own pages stay at `/$org/...`: the incident inbox across
projects (`/$org/incidents`, each row linking into its project), reports,
status pages, organization-wide maintenance windows, settings and the
account. A slug the caller's projects do not include is not found, as is
an object id named under a project it is not in.

The sidebar's header is the switcher for both levels (DESIGN.md,
Switcher): the project's name over the organization's, or on an
organization page the organization's over "All projects". Its menu has a
search past eight projects, Recent (the last three the person opened,
kept on the account), every project the person reaches with its status
dot, New project, then the organization: all projects (its overview),
organization settings, switching organization and a new organization.
Switching keeps the section and lands a detail page on its section's list.
The sidebar holds the project's pages and a few of the organization's in a
project, and the organization's own on its pages. No page filters by
project or asks for one: the path is the scope. `/$org` is always the
organization overview, and signing in lands on the last page open (a
cookie naming the person and the page; another person signing in on the
same browser lands on their own first organization).

### Navigation

- **All projects** (`/$org/projects`, list page): status, checks, failing
  checks, open incidents, suite health and the caller's role, worst first.
- **Overviews**: the organization's at `/$org` lists projects worst first
  with open incidents across them; a project's at `/$org/$project`. Both
  are in DESIGN.md, Dashboard, with their empty states.
- **Creating a project** is a dialog (name, slug derived and editable,
  description, default access) opened from the switcher, All projects,
  the organization overview, the Create menu and the command menu, for
  whoever holds `projects.create`. A slug a visible project holds steps to
  the next free one as it is derived; one only a private project holds is
  refused naming the next free one. It lands on the new project's overview.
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
variables, secrets, browser files, tunnels and their tokens, trust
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
- `PUT /projects/{project}/visit` records that the person opened it now;
  a key has no person and is refused. `GET /overview` answers
  `suiteRuns`, the default-branch runs of the last 30 days and how many
  passed. `PATCH /projects/{project}` takes any of
  `name`, `slug`, `description`, `defaultAccess`.
- `GET /orgs/{org}/projects/{project}/members` answers people, groups and
  keys with their standing; `PUT` with one of `userId`, `groupName` or
  `keyId` and a `role` sets a membership; `DELETE .../members/{member}`
  removes one. `POST .../api-keys` makes a guest key for the project alone.
- A project's maintenance list holds its own windows and then the
  organization's, which cover it too; it changes only its own.
- `GET /orgs/{org}` carries the caller's `role`, `can` and the
  organization's `membersCreateProjects`. Members, invitations and keys
  carry `projects`, each a `projectId` and a `role`.
- Events: every event carries `projectId`, or none for an organization
  event, and the stream shows a subscriber only those of projects it
  reaches. `project.updated` on every project write (visual settings
  included), `access.updated` on a membership, default access or member
  role change.
- Unchanged: the runner protocol (`/runner/v1/*`), the tunnel socket,
  heartbeat pings, public status pages and the CI token exchange.

### CLI, deploy file, MCP

- Every project command finds its project from `--project`, then
  `FERRICHECK_PROJECT`, then `project` in `ferricheck.toml`; with none, it
  fails naming the projects the credentials reach. Commands that read a
  deploy file take the file's `project`, which is required, and refuse a
  `--project` or `FERRICHECK_PROJECT` that names another.
- `ferricheck projects list|show|create|rename`; output names the project
  and prints project URLs (`/acme/storefront/checks/...`).
- Every MCP tool about a project's objects takes `project`, a slug, and
  nothing else to name it. `list_projects` answers each project's role and
  counts; `get_project` answers one.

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
- **The organization's sidebar** lists All projects beside Overview, so the
  list page has a place in the navigation in both states.
- **Project routes stay organization routes** until phase 5: the project's
  Routes page lists the organization's routes for the project or its
  checks and edits them for whoever holds the organization's
  `alerts.edit`, and lists every-project routes read-only.
- **No one removes themselves**: removing a member is a members admin's,
  and the API refuses it for one's own membership; there is no leaving an
  organization from the Members page.
- **A project's audit log exports** on its own path, as the organization's
  does.
- **The last project still cannot be deleted** until phase 4's restorable
  delete, though an organization starts with none.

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
4. **Lifecycle**: archive, soft delete with restore, slug aliases, moving
   checks between projects.
5. **Inheritance and aggregates**: project routes and maintenance with
   inherited organization ones, the incidents inbox, report facets, the
   audit log per project.
