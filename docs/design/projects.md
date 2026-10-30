# Projects

How ferricheck models projects, who reaches each one and with what role,
and what each screen shows of it. `DESIGN.md` holds the components;
`ARCHITECTURE.md` (Tenancy and auth) holds how a request is checked. This
document is the product design the two serve. It is built in five phases;
the first, the access model, is built, and the rest are described as they
are meant to be.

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

Handlers ask for an action, never a role: `allow(project, ProjectAction)`
inside a project, `require(OrgAction)` across the organization. Each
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
| `project.edit` | admin | `admin` |
| `access.edit` | admin | `admin` |
| `project.delete` | admin | `admin` |

| Organization action | Role | Scope |
| --- | --- | --- |
| `projects.create` | member, or admin when members may not | `admin` |
| `organization.edit` | admin | `admin` |
| `organization.delete`, `owners.manage`, `billing.manage` | owner | `admin` |
| `members.manage`, `keys.manage`, `sso.manage`, `locations.manage`, `audit.read` | admin | `admin` |
| `values.edit` (organization values) | admin | `secrets:write` |
| `channels.edit`, `status_pages.edit` | admin | `alerting:write`, `status_pages:write` |
| `alerts.edit` (routes, escalation, maintenance) | member | `alerting:write` |
| `notices.post` | member | `status_pages:write` |
| `incidents.open` (an incident no check raised) | member | `incidents:write` |

What belongs to the organization and no project (an incident no check
raised, a status page) reaches everyone but guests. Guests still read the
organization-wide settings project work refers to (locations, members,
channel names) and change none of them.

## Screens

### Project settings

The project page (Settings, General, Projects, a project) opens with its
access, then its values:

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

### Rights in the web

Every button, menu item and card reads `can`: Run now and Edit on a check
need `checks.run` and `checks.edit` in its project; the Create menu offers
what the caller may make and shows not at all when that is nothing; the
project page's values need `values.edit`, its visual settings and CI
trust `project.edit`; tunnels `tunnels.edit`; screenshot review
`visual.review`; a suite run's Cancel `suites.run`; organization settings
their organization action. Create forms list only the projects the caller
may create in. Live `access.updated` events refresh every query of the
organization, since any list may hold more or less.

## API

- `GET|POST /orgs/{org}/projects`, `GET|PATCH|DELETE
  /orgs/{org}/projects/{id}`. A project carries `defaultAccess`, the
  caller's `role` and `can`. `POST` takes `defaultAccess`; `PATCH` takes
  any of `name`, `slug`, `defaultAccess`.
- `GET /orgs/{org}/projects/{id}/members` answers people, groups and keys
  with their standing; `PUT` with one of `userId`, `groupName` or `keyId`
  and a `role` sets a membership; `DELETE .../members/{member}` removes one.
- `POST /orgs/{org}/projects/{id}/api-keys` makes a guest key for the
  project alone.
- `GET /orgs/{org}` carries the caller's `role`, `can` and the
  organization's `membersCreateProjects`.
- Members, invitations and keys carry `projects`, each a `projectId` and a
  `role`. `whoami` answers a key's or agent's `projects`, or none for one
  reaching every project.
- Testing an unsaved definition (`POST /checks/test`) names its project,
  like the check it would be.
- Events: `project.updated` on every project write, `access.updated` on a
  membership, default access or member role change.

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

## Phases

1. **The access model** (built): the rule, `project_members`, guests,
   default access, `role` and `can`, the Access cards, invitations and keys
   with memberships.
2. **The project as an API resource**: project paths (`/projects/{project}`
   by slug) for everything project-scoped, events carrying `projectId`,
   incidents and maintenance windows with a project, the CLI's project
   resolution and `ferricheck projects`, MCP tools taking `project`.
3. **The web on the project path**: `/$org/$project/...`, the sidebar's
   project switcher, organization and project overviews, All projects, the
   two settings menus and onboarding's first project.
4. **Lifecycle**: archive, soft delete with restore, slug aliases, moving
   checks between projects.
5. **Inheritance and aggregates**: project routes and maintenance with
   inherited organization ones, the incidents inbox, report facets, the
   audit log per project.
