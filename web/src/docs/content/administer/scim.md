---
summary: Let your identity provider add, change and remove members.
---

Create a SCIM token under Settings, Single sign-on, and give the identity
provider the base URL `{public URL}/scim/v2` with the token as a bearer
token. Users and Groups are supported, with `filter=userName eq "…"` and
`displayName eq "…"` lookups and PATCH as Okta and Entra ID send it.

- Creating a user adds the person to the organization in the default role,
  making their account when there is none. Only addresses in the
  organization's verified domains are accepted.
- `active: false` suspends the membership; `DELETE` removes it. Both end
  every session the person has (sessions are not per organization, so they
  sign in again elsewhere too) and revoke the API keys they made in the
  organization. Their account stays.
- Groups map to roles through the same group mappings as SSO.
- The last owner cannot be suspended or removed.
