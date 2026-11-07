---
summary: Sign in through your identity provider with OpenID Connect, with verified domains and group roles.
---

An organization admin sets it up under Settings, Single sign-on:

1. Add the email domain and publish the TXT record it shows, at
   `_ferricheck.<domain>` with the value `ferricheck-domain-verification=…`,
   then verify. One organization can prove a domain.
2. Register ferricheck with the identity provider as a web application with
   the redirect URI `{public URL}/api/v1/auth/sso/callback`, then enter the
   issuer URL (its `/.well-known/openid-configuration` must name the same
   issuer), client id and secret. The secret is stored encrypted and never
   shown again. Saving with SSO on reads the discovery document, so a wrong
   issuer fails there.
3. Choose the default role, whether to create accounts on first sign-in,
   and map the provider's groups (the `groups` claim unless renamed) to an
   organization role or to roles in projects only. With mappings, groups
   decide a member's access at each sign-in; someone in no mapped group
   gets the default role. Owners are never changed by a mapping.
4. Optionally require SSO: password and social sign-in are then refused for
   addresses in the verified domains, except for the organization's owners.
   Keep an owner with a password and two-factor authentication as the way
   back in if the provider breaks.

The sign-in page offers "Continue with SSO" for an address whose domain is
verified. The provider is trusted only for addresses in the organization's
verified domains. Requests to it go through the egress client, so an issuer
on a private address needs `FERRICHECK_ALLOW_PRIVATE_EGRESS`.

Where DNS cannot be reached from the control plane, point
`FERRICHECK_DNS_RESOLVER` at a nameserver that can. As a last resort an
operator can mark a domain proven by hand once ownership is established
another way:

```sql
UPDATE org_domains SET verified_at = now()
WHERE domain = 'example.com' AND org_id = (SELECT id FROM organizations WHERE slug = 'acme');
```
