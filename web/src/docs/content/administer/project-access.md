---
summary: Who reaches each project and with what role: default access, memberships and groups.
---

Every principal (a person's membership, an identity-provider group, an
API key) has an organization role, owner, admin, member, viewer or guest,
and any number of project memberships, each admin, member or viewer. Its
role in a project is the highest of:

1. admin, when its organization role is owner or admin;
2. the project's default access (none, viewer, member or admin), capped by
   its organization role: a viewer gets viewer at most, a guest nothing;
3. each membership it holds itself or through a group.

- A private project has default access none, so only owners, admins and
  its members reach it; a guest reaches only the projects it holds
  memberships in. Anything in a project the caller does not reach answers
  404, read or written.
- Project admins change the project's settings, access, values,
  environments, browser files, tunnels, CI trust, routes and windows, and
  archive or delete it. Members work with its checks, suites, sessions,
  agent runs and incidents and review its screenshots. Viewers read.
- Memberships are set on a project's Access page or with `PUT
  /api/v1/orgs/{org}/projects/{project}/members` naming one of `userId`,
  `groupName` or `keyId` and a `role`. Invitations and new keys can carry
  them. A group's memberships apply to whoever the identity provider last
  reported in it.
- A key with a role holds the scopes of the most it holds anywhere; a key
  with scopes is narrowed to them wherever its role reaches. A CI token
  exchanged under a trust policy is a guest holding the policy's project.
- Organization-wide settings that project work refers to (locations,
  members, channel names, the organization's routes and windows) are
  readable by guests, who change none of them.
- A private location can be kept to chosen projects (Private locations
  inside a company network, step 6); `GET
  /api/v1/orgs/{org}/projects/{project}/locations` answers the ones a
  project may use.
