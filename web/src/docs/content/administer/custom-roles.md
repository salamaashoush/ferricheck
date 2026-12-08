---
summary: Roles your organization defines from the actions the built-in roles are made of, given wherever a built-in role is.
---

The built-in roles are fixed sets of actions: an admin manages settings and
every project, a member works in projects, a viewer reads. A custom role
names its own set, for the people and keys whose work falls between them:
a responder who runs checks and answers incidents without editing them, an
auditor who reads the audit log without administering anything, a billing
contact who manages the plan and nothing else.

Make one under Settings, Roles (`POST /api/v1/orgs/{org}/roles`). A role
has a name, a description, what it reads as, and its actions:

- **Reads as** `viewer` or `guest`. A viewer-based role reads every project
  open to the organization and what belongs to the organization (status
  pages, locations, alert channels). A guest-based role reads only the
  projects it is given, through project memberships.
- **Organization actions** are taken across the organization: creating
  projects, settings, members and roles, API keys, single sign-on, the
  network allowlist, billing (`billing.manage`), BYOK AI provider settings
  (`ai.manage`, kept separate from billing so teams can delegate `/ai-provider`
  without billing privileges), locations, organization variables, alerting,
  status pages and reports, the audit log and its destinations. Deleting
  the organization and managing its owners stay with owners.
- **Project actions** are taken in every project the holder reaches:
  editing and running checks, responding to incidents, suites, browser
  sessions, screenshot review, share links, project variables, tunnels,
  project alerting, project settings and access, archiving and deleting,
  and the project's audit log.

The actions are the ones the API's `can` lists name (`members.manage`,
`checks.run`, ...), so a role allows exactly what its list says, on every
route and MCP tool, and the web app offers exactly that.

## Giving a role

A custom role goes wherever a built-in one does:

- a member's organization role (Settings, Members), and an invitation's;
- an API key's role (`customRoleId`), which then holds the scopes its
  actions need, and no more than its creator holds;
- an identity-provider group (Settings, Single sign-on, Group roles): its
  actions apply to whoever the provider last said is in the group, on
  every request, alongside their own role;
- a membership in one project (the project's Access card, or the
  `projects` of an invitation or key), where it reaches the project as a
  viewer and adds its project actions there.

Someone holding several roles (their own, their groups', a membership in a
project) may take every action any of them allows.

## Who changes roles

Defining roles takes `members.manage`. Nobody makes, edits or gives a role
allowing an action they cannot take themselves, or reading as more than
they read: someone holding a guest-based role makes and gives only
guest-based ones. Nobody gives a built-in role above their own: an admin
hands out any custom role, a custom role holding `members.manage` hands
out roles within its own actions. In a project, `access.edit` gives roles
up to what its holder has there.

The same holds for taking away. A role, a membership in the organization
or in a project, a group's mapping, an API key, an invitation, or a
connected agent of someone holding more than the caller could give is not
theirs to change, revoke, remove or delete.

Single sign-on (`sso.manage`) stays with the built-in roles that hold it,
as owning the organization does: whoever sets up the identity provider and
its SCIM tokens can sign in as, and provision, any address in the
organization's domains, which no narrower role could bound. A SCIM token an
owner made is revoked only by an owner. A role stored with it before this
rule holds none of it.

Two keys stay with admins whatever a custom role allows, since what holds
them receives more than the role reaches: a private location's keys (its
runners are handed the secrets of every check run there, in every
project), with `locations.manage`, and a tunnel's keys (its agents see
every request the project's checks send through it), with `tunnels.edit`.
Making a tunnel answers its first key, and renaming one changes what later
runs and deploys that name it reach, so both are an admin's too. A run's
own tunnel, which `ferricheck run --tunnel` opens, is not: it keeps the
name it was opened with, and only the run that opened it reaches it. A custom role
still manages the location or the tunnel itself, and deletes one.

A CI trust policy is changed or deleted only by someone who could hold
every scope its tokens get, as one is made.

An edit applies to every holder from their next request, on every server:
nothing is cached past a request. A role nobody holds is deleted at once.
One in use is deleted only by naming the role its holders move to
(`DELETE /api/v1/orgs/{org}/roles/{id}?replacement=member`, or another
custom role's id), and every member, group, invitation, key and project
membership moves in the same change. Creating, editing and deleting roles,
and every change of who holds one, is in the audit log.

## Plans

Custom roles come with the Enterprise plan, up to 50 an organization.
