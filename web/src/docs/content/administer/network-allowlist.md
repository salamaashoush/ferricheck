---
summary: Admit your members, keys and agents only from your own networks, with an owner's recovery code if the list ever shuts you out.
---

A network allowlist names the IPv4 and IPv6 addresses and ranges your
organization is reached from. With one set, every request for the
organization from another address is refused with `403` and recorded in
the audit log as `network.refused`, once per address every ten minutes and
at most 30 times an hour, so a scanner cannot fill the log. Refusals past
that are counted, and once the hour is over one
`network.refusals_suppressed` entry says how many there were.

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
  the connect URLs of browser sessions;
- previews of unpublished status pages, and your on-call shifts across
  organizations;
- calendar feeds of your shifts: a feed carries an organization with a
  list only if its URL was made from an address the list admits. Calendar
  servers read the feed from wherever they run, so the address reading it
  decides nothing; make the URL again from inside the list to add the
  organization's shifts.

A live view, CDP or MCP connection to a browser session, or the live event
stream, that is open when the list changes to leave its address out ends
at once, as it does when its holder loses access.

From outside the list, a member's account still names the organization
(`refusedOrganizations` in `GET /api/v1/me`) and nothing else about it, so
the app can say the list refuses them and show an owner the way back in.
`GET /api/v1/whoami` for a key outside the list names the organization and
the refusal, and no role or scope.

What is not member access works from anywhere: runners and tunnel agents
(which hold their own keys), public status pages and their subscriptions,
share links, heartbeat pings, and inbound webhooks from
Stripe, Twilio and incident tools. ferricheck's own staff, granted by the
operator and audited, look in read only and are held to the list like
everyone else.

The address is the one the connection came from or, where the server runs
behind a proxy it trusts (`FERRICHECK_TRUST_PROXY`), the right-most
`X-Forwarded-For` entry that proxy appended. No other forwarded header is
read.

## Not locking yourself out

Saving a list that leaves out the address you are saving from is refused
unless you confirm it (`"confirm": true`), since it ends your own access
from there at once.

A list naming any network is in force only while an owner holds a recovery
code. Each owner may hold their own: an owner saving the first list, signed
in, is given one with it, shown once, and any owner can take one under
Settings, Network (`POST /api/v1/orgs/{org}/network/recovery-code`), which
replaces only their own. Until an owner holds one, anyone else saving a
list, an admin or an API key such as Terraform's, is refused with `409`.

While a list is in force, the last owner holding a code cannot give up
being an owner themselves: leaving, or demoting themselves, is refused with
`409` until another owner takes a code. Taking someone's access away always
goes through: another owner demoting or removing them, or the identity
provider deactivating or deleting them over SCIM. When that leaves no
owner holding a code, it is in the audit log, every remaining owner is
emailed, and owners see a notice on the organization's General settings
and on the allowlist until one of them takes a code.

Keep the code somewhere you can reach from outside the networks you list.
If the list ever shuts every owner out, an owner signs in as usual, from
anywhere, and redeems the code at `/network-recovery` (`POST
/api/v1/orgs/{org}/network/recover`):

- the code is spent, and every owner is told by email; it is yours alone,
  so another owner cannot spend it;
- for 15 minutes that one session may read and save the allowlist, and
  nothing else of the organization;
- the session must meet the organization's two-factor policy, and a wrong
  code is limited to five tries an hour;
- the answer carries a new code, shown once, so an owner always holds one.

## Plans

The network allowlist comes with the Enterprise plan, up to 200 entries.
