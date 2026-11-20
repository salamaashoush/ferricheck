---
summary: Inviting people, the five organization roles, guests, and what leaving or removing someone does.
---

People join an organization by invitation, by signing in through its single sign-on, or through SCIM. Each has an organization role and, through projects' access, a role in each project; see [Concepts](/docs/get-started/concepts#roles) for the roles and [Project access](/docs/administer/project-access) for how a project's access is worked out.

## Inviting

Owners and admins invite people under **Settings**, then **Members**: an address, a role, and optionally projects the person joins as a member, viewer or admin. The invitation email works for 7 days (`FERRICHECK_INVITATION_SECONDS` on a self-hosted install) and only for the address it was sent to; the sign-up it leads to already knows the address. A guest reaches only the projects their invitation or a project's admins give them.

## Roles

Owners manage owners, billing and deleting the organization; admins everything else. Change a member's role in place on **Members**. Where the built-in roles do not fit, give a [custom role](/docs/administer/custom-roles) instead: one your organization defines from the same actions. An organization that requires two-factor authentication refuses members without it, except in sessions from its own identity provider.

## Leaving and removing

Anyone can leave an organization from their account, except its only owner. Removing a member, or a member leaving, revokes the API keys they made and disconnects the agents they connected in the organization.
