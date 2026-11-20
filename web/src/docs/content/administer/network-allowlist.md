---
summary: Admit your members, keys and agents only from your own networks, with an owner's recovery code if the list ever shuts you out.
---

A network allowlist names the IPv4 and IPv6 addresses and ranges your
organization is reached from. With one set, every request for the
organization from another address is refused with `403` and recorded in
the audit log as `network.refused`, once per address every ten minutes and
at most 30 times an hour, so a scanner cannot fill the log.

Set it under Settings, Network, or with `PUT /api/v1/orgs/{org}/network`:

```json
{ "entries": [{ "cidr": "203.0.113.0/24", "note": "Office" }, { "cidr": "2001:db8::/32" }] }
```

An empty list admits every address. Each entry is an address or a range
in CIDR notation with no bits past its prefix; a range of every address is
refused, since clearing the list does that.

## What it covers

Member access to the organization, however it arrives:

- people signed in to the web app, the CLI's login and the API;
- API keys, and tokens CI jobs exchange their identity tokens for;
- agents connected over OAuth, and every MCP tool call;
- SCIM provisioning from your identity provider;
- links in pages that act as the person paged (acknowledge, resolve), and
  the connect URLs of browser sessions.

What is not member access works from anywhere: runners and tunnel agents
(which hold their own keys), public status pages and their subscriptions,
share links, calendar feeds, heartbeat pings, and inbound webhooks from
Stripe, Twilio and incident tools. ferricheck's own staff, looking in on a
support request, read from the operator's network.

The address is the one the connection came from or, where the server runs
behind a proxy it trusts (`FERRICHECK_TRUST_PROXY`), the right-most
`X-Forwarded-For` entry that proxy appended. No other forwarded header is
read.

## Not locking yourself out

Saving a list that leaves out the address you are saving from is refused
unless you confirm it (`"confirm": true`), since it ends your own access
from there at once.

The first owner to save a list is given a recovery code, shown once; an
owner can issue a new one from the same page, which replaces the old.
Keep it somewhere you can reach from outside the networks you list. If
the list ever shuts every owner out, an owner signs in as usual, from
anywhere, and redeems the code at `/network-recovery` (`POST
/api/v1/orgs/{org}/network/recover`):

- the code is spent, and every owner is told by email;
- for 15 minutes that one session may read and save the allowlist, and
  nothing else of the organization;
- the session must meet the organization's two-factor policy, and a wrong
  code is limited to five tries an hour.

Saving the list then issues the owner a fresh code.

## Plans

The network allowlist comes with the Enterprise plan, up to 200 entries.
