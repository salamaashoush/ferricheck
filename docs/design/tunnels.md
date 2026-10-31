# Tunnels

How ferricheck models a way into a private network, what each screen shows,
and how the server keeps one account of it. `DESIGN.md` holds the
components and the status vocabulary; `ARCHITECTURE.md` (Tunnels) holds
the streams, routing, the agent and the health loop. This document is the
product design the two serve, built to read like `locations.md` wherever
the two meet.

## The model

- **Tunnel.** A named way into one private network, owned by a project.
  Checks, suite runs and sessions in that project name it, and their
  connections leave from inside the network. It reaches only what its
  **allowlist** names. It is the alternative to a private location for
  "ferricheck's runners do the work, and need to reach a few hosts".
  Checks refuse another project's tunnel and a run's tunnel.
- **Agent.** One running `ferricheck tunnel` process inside the network.
  It connects out and carries the tunnel's connections. Several agents
  share a tunnel for redundancy; each appears by itself when it connects,
  with its host, version, address, how many sockets it holds of those it
  keeps, its own `--allow` list when it has one, and the key it used.
- **Tunnel key.** The secret agents start with (`fct_`). A tunnel holds
  several named keys, each shown once and then by its last four
  characters, with an optional expiry. The key decides the tunnel, so the
  `--name` an agent was started with is recorded beside it and never
  checked: a renamed tunnel keeps its agents.
- **Run tunnel.** An ephemeral tunnel `ferricheck run --tunnel` opens for
  one CI run, with one key, and closes when the run ends. It never alerts.

Words: the UI says tunnel, agent, key, allowlist and traffic. A
"connection" is one TCP connection a job opened through the tunnel (a
traffic row); an agent's WebSockets are its sockets, shown only as a
number.

## Status

One vocabulary, computed on the server (`api/tunnels.rs`) and used by every
screen, the CLI, the MCP tool and the alert:

| Tunnel | Agent | Meaning |
| --- | --- | --- |
| Online | Online | An agent holds a socket now (a tunnel: any agent does) |
| Degraded | | An agent connected 30 seconds holds fewer sockets than it asked for, or over a fifth of the last 15 minutes' connections (at least 5) were unreachable or timed out |
| Offline | | Had an agent, none now |
| | Disconnected | Said goodbye when it stopped |
| | Lost | Its sockets went away without a goodbye |
| | Removed | An admin disconnected it, or revoked its key with it |
| Never connected | | No agent ever connected |
| Closed | | A run's tunnel whose run ended |

Online says nothing about whether hosts answer; Traffic shows that, and
the agents list says so in its footer. An offline tunnel is red only when
checks go through it (`attention`); one that never connected turns red
once its alert went out. Outdated and Unsupported are badges beside an
agent, as for runners, and "Started as `office-old`" marks an agent whose
`--name` a rename left behind.

## What a tunnel failure does to a run

A check run through a tunnel that had no agent for a connection it tried,
and failed, is reported by the runner as an error with cause
`tunnel_offline`. It reads Not judged, naming the tunnel and linking it,
and it opens no incident, counts in no streak or uptime and alerts none of
the check's routes; the tunnel's own offline alert tells the people who
run its agent. It is not retried from another location either, since
every location goes through the same tunnel. A run that failed for any
other reason stays failed. Runner protocol 4 carries the verdict, so a
verdict means one thing: an older runner handed a job naming a tunnel
settles it as a platform error that says to upgrade it.

## Keys and rotation

Rotation is: create a second key, restart the agents with it, revoke the
first. Both keys work meanwhile, and the old key's row shows its agents
falling to none. Revoking refuses new sockets with the key; "Also
disconnect the agents using it", checked by default, tells them to stop as
after a leak. **Disconnect** on one agent's row does the same for that
process alone, and the same process is refused if it dials again; a
process started again with a key that works connects as a new agent, so
revoking the key is how a host is kept out.

Tunnels made before keys had a single token, and their agents enrol again
with a key. A token kept only as a hash has no last four characters to
show, so a migrated "default" key would be one nobody saw made, listed by
nothing; with nothing released, re-enrolment kept one credential model and
no migration path.

## Health and alerting

- `tunnel_agent_sessions` keeps one row per agent process, kept 30 days
  after it left. A socket's release marks the agent lost when it was its
  last; the goodbye a stopping agent sends marks it disconnected; the
  tunnel health loop (every 30 seconds, `FOR UPDATE SKIP LOCKED`) marks
  lost the agents a dead replica held, at the time they were last seen.
- The offline alert is on by default at 5 minutes (1 to 1440, or off). It
  covers a tunnel whose checks have had no agent for the delay and one with
  checks that never had an agent, once the delay has passed since it was
  made; a tunnel no check uses never alerts. It goes to the organization's
  platform alert channels, or to owners and admins by email, and an agent
  returning sends the recovery. Turning the alert off, moving the checks
  off the tunnel or archiving its project clears it silently.
- Events, each published inside the transaction that caused it:
  `tunnel.updated` with `change` of `created`, `allowlist`, `deleted`,
  `closed`, `stopped`, `key_created`, `key_revoked`, `agent_connected`,
  `agent_lost`, `agent_goodbye`, `agent_disconnected`, `agents`, `offline`
  or `recovered`. The web app refreshes its tunnel queries on all of them.

## Screens

```
Tunnels (sidebar)                 /$org/$project/tunnels   (every project's: /$org/tunnels)
  <tunnel>                        /$org/$project/tunnels/$tunnelId            Agents tab
    Traffic                       /$org/$project/tunnels/$tunnelId/traffic
    Checks                        /$org/$project/tunnels/$tunnelId/checks
    Keys                          /$org/$project/tunnels/$tunnelId/keys
    Settings                      /$org/$project/tunnels/$tunnelId/settings
    Add an agent                  /$org/$project/tunnels/$tunnelId/agents/new
```

- **Tunnels** is a section of the project in the sidebar, a list page at
  the wide width, not a setting; at organization level it lists every
  project's, with a Project column and facet. One line above the table for
  tunnels whose checks have no agent. Then the tunnels (New tunnel beside
  the H1) as a table: status, name,
  agents online, what it reaches, checks; a search and a status filter
  kept in the URL. The empty state offers New tunnel and points to
  private locations for checks that should run inside. Run tunnels below,
  each naming the suite run it carried. New tunnel is a dialog (name,
  allowlist, description) that lands on Add an agent with its first key,
  `default`, shown once.
- **A tunnel** is a detail page. Its header has the status, project,
  agents online, checks, allowlist size and the minimum agent version when
  the operator set one, with Add an agent and a menu holding Rename and
  Delete (Close for a run's tunnel). Below it sit the one condition worth a
  line (offline with the checks not judged, never connected, degraded with
  why, outdated agents, a closed run) and four numbers: agents with their
  sockets, connections and failed connections in the last hour, checks. A
  tunnel that never connected shows one empty state in place of the
  numbers. Tabs: Agents, the default (current and recent, Show removed in
  the URL, each with a Disconnect menu); Traffic (window, outcome and
  target filters in the URL, totals and Load more); Checks; Keys (Create
  key reveals it once; Revoke asks with the disconnect choice); Settings
  (allowlist, offline alert, description). A run's tunnel has Agents and
  Traffic only. Delete with checks lists them, up to ten, with Show checks
  in place of a confirm button.
- **Add an agent** is a page, by the exception DESIGN.md makes for adding a
  runner. Its Key card shows the key just made, or creates one, or uses one
  the tunnel has, the commands then reading `FERRICHECK_TUNNEL_KEY` where
  they run. Options rewrite the commands (sockets, its own allowlist, a
  health address). Install commands cover Docker, Compose, Kubernetes (the
  key from a Secret, two replicas with probes on `/readyz`), a Linux
  service and the binary. A connection card turns into the agent's row on
  `tunnel.updated`, with a poll behind it.
  A key made on the list or the Keys tab reaches this page in the tab's
  memory only, never in a URL.
- **Elsewhere.** The check detail's header names its tunnel; a run's
  verdict names it when it had no agent, and the run's rail lists what the
  run sent through it; a session's details name it.

Rights come from the project's `can` (`tunnels.edit`); members read
everything and see "Only this project's admins manage its tunnels" where
actions would be.

## API

Under `/api/v1/orgs/{org}/projects/{project}`:

- `GET /tunnels` (`?closed=true` adds ended run tunnels), `GET`, `PATCH`
  (`name`, `description`, `allowlist`, `offlineAlertMinutes`) and `DELETE
  /tunnels/{id}`; `POST /tunnels` answers `{ tunnel, key }`, the first key
  with its token.
- `GET /tunnels/{id}/agents` (`?removed=true`), `POST
  /tunnels/{id}/agents/{agent}/disconnect`.
- `GET` and `POST /tunnels/{id}/keys` (`name`, `expiresAt`), `DELETE
  /tunnels/{id}/keys/{key}` (`?disconnect=true`).
- `GET /tunnels/{id}/streams` (`outcome`, `kind`, `host`, `since`,
  `before`, `limit`) answers `{ items, nextCursor, totals }`.
- `GET /tunnels/{id}/install`: the image and versions the commands use.
- `GET /checks?tunnel=`; `tunnel` on a run, a suite run and a session;
  `GET /runs/{id}/traffic`.
- `POST /tunnels/ephemeral`, `DELETE /tunnels/ephemeral/{id}` as before.

`Tunnel` carries `status`, `attention`, `agentsOnline`, `sockets`,
`socketsWanted` (named for sockets, since they count sockets rather than
agents), `shortAgents`, `outdatedAgents`, `windowConnections`,
`failureShare`, `recent`, `keys`, `offlineAlertMinutes`,
`offlineAlertedAt`, `lastConnectedAt`, `offlineSince`, `minAgentVersion`
and `suiteRun`; it no longer has `connected`, `agents` or
`tokenRotatedAt`. `POST /tunnels/{id}/token` is gone.

The agent protocol (2): `GET /tunnel/v1/socket` with `Authorization:
Bearer fct_…` and `agent`, `connection`, `sockets`, `version`,
`protocol`, and optionally `name`, `hostname` and `allow`; a `stop`
message ends the agent for good; `POST /tunnel/v1/goodbye` `{ agent }`.
An agent sending no protocol, or older than `FERRICHECK_MIN_TUNNEL_VERSION`,
is answered `426` with how to upgrade; a removed one `410`; a wrong,
expired or revoked key `401`.

The CLI: `ferricheck tunnels list|get|create|keys list|create|revoke|
allowlist|delete`, with the CLI's usual `--output json`, resolving the
project as every project command does. MCP: `get_tunnel` (status, agents,
the last hour), allowed for `checks:read`.

## What others do, and what we took

From Cloudflare Tunnel, ngrok, Sauce Connect, BrowserStack Local,
LambdaTest and Checkly (researched October 2026):

- Named health states with the caveat that they cover the agents, not the
  hosts (Cloudflare), mapped onto the location words.
- An alert on a state change, and failures it causes labelled as a tunnel
  problem rather than the target's (Cloudflare, Checkly).
- Rotation without an outage plus a kill switch (Cloudflare's refresh and
  delete all connections, Checkly's two keys).
- A row per agent with Disconnect (Cloudflare connectors, ngrok sessions).
- A traffic table in ngrok's TCP inspector's shape: metadata only, an
  outcome per row, filters, linked from the failed run.
- A local readiness endpoint (Sauce Connect's `/readyz`).

Not taken: an always-retrievable token, since keys are kept hashed; the
account API key as the tunnel credential; name collisions that evict a
live agent, since agents with one key pool. Nor silently routing unmatched
hosts around the tunnel, which would measure the wrong network, full
request capture (TLS is never opened), or a per-agent block, since
revoking the key covers a compromised host. CI jobs can open run tunnels with an OIDC-exchanged
token today, since trust policies grant `suites:run`; nothing more is
built for it.
