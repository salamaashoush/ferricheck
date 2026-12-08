---
summary: Reach hosts only your network can, from a shared location, through an agent inside it.
---

A tunnel lets jobs on any location reach hosts only one network can reach,
a staging app behind a firewall or an app on a developer's laptop, without
opening anything inbound. It belongs to a project. A lightweight standalone
agent inside the network, `ferricheck-tunnel` (or `ferricheck-runner tunnel`),
connects out to the control plane and opens
connections there for the jobs that name the tunnel: checks (the Tunnel
field of the check form, `tunnelId` in the API, `tunnel = "office"` in a
declaration), suite runs (`ferricheck run --tunnel office`) and browser
sessions, recordings among them (`tunnelId`, `ferricheck session open --tunnel
office`, or `create_session`'s `tunnel_id` for an agent).

1. Create the tunnel under the project's settings, Tunnels (or
   `POST /api/v1/orgs/{org}/projects/{project}/tunnels`, or
   `ferricheck tunnels create office --allow ...`) with an allowlist. Its
   first key, `default`, is shown once, on the Add an agent page with the
   commands for Docker (`ghcr.io/salamaashoush/ferricheck-tunnel`, ~25 MB),
   Compose, Kubernetes, a Linux service and the binary.
2. Install the binary (`curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh -s -- --bin ferricheck-tunnel`) or run the container where the hosts are reachable:

   ```bash
   FERRICHECK_URL=https://ferricheck.example.com \
   FERRICHECK_TUNNEL_KEY=fct_... \
   ferricheck-tunnel --name office
   ```

   Use `ferricheck-tunnel healthcheck --url http://127.0.0.1:9090/readyz` for
   container readiness probes without `curl`.

   The key decides the tunnel; `--name` is only shown beside the agent, so
   renaming the tunnel keeps its agents working. It keeps
   `FERRICHECK_TUNNEL_CONNECTIONS` (3 by default, at most 8) WebSockets to
   the control plane, through `HTTPS_PROXY` when one is set, and reconnects
   with backoff when one drops; the tunnel's connections are spread across
   them. Agents started with any of the tunnel's keys on other machines
   share the traffic, and the tunnel stays up while any is connected. A
   machine can run a runner and an agent side by side. With
   `--health-addr 127.0.0.1:9090` it answers `/healthz` while it runs and
   `/readyz` while it holds a socket, for an orchestrator's probes. Stopped
   with SIGTERM or Ctrl-C it says goodbye, so its page reads Disconnected
   rather than Lost. A key that is wrong, expired or revoked, an agent an
   admin disconnected, and an agent older than the control plane accepts
   stop rather than retry, each saying why.

Allowlist entries are `host:ports`, at most 64:

- `intranet.example.com:443` is that name; `*.corp.example.com:443` the
  names below the domain, not the domain itself; `10.0.0.0/8:*` and
  `[fd00::/8]:443` addresses in a range; `*:443` any host at a public
  address. Ports are numbers, ranges (`8000-8100`) or `*`, comma separated.
- The agent resolves names itself and connects only to an address an entry
  admits, without resolving again, so a name cannot answer one address to
  the check and another to the connection. A name an entry spells out may
  resolve to a private address, that being what a tunnel is for; through
  `*` or an address entry, a private, loopback or link-local address is
  reached only when a range lists it.
- The control plane checks each connection against the list before routing
  it, and the agent checks the addresses again. `--allow` (or
  `FERRICHECK_TUNNEL_ALLOW`, entries separated by spaces) gives the agent a
  list of its own that every connection must also pass, so a control plane
  sending a wider list, compromised or misconfigured, still reaches nothing
  beyond what the agent's operator allowed. Set it wherever that matters.
- A change to the list reaches connected agents at once. A tunnel that
  checks use cannot be deleted; the refusal names them.

To rotate a key without an outage, create a second one (Keys tab, or
`ferricheck tunnels keys create office --name 2026-q4`), restart the agents
with it, and revoke the first. Revoking refuses new sockets with the key;
"Also disconnect the agents using it", on by default in the web app and
`--disconnect` in the CLI, stops them at once as after a leak. Disconnecting
one agent from its row does the same for that process alone; whatever
started it may start it again as a new agent, so revoke its key to keep a
host out.

**Status and alerts.** A tunnel reads Online while an agent holds a socket,
Degraded when an agent connected for 30 seconds holds fewer sockets than it
asked for or over a fifth of the last 15 minutes' connections (at least 5)
were unreachable or timed out, Offline once its agents are gone, Never
connected before the first, and Closed for a run's tunnel that ended.
Online says nothing about whether hosts answer; Traffic shows that. A
tunnel whose checks have had no agent for its offline alert's delay (5
minutes unless changed, off with `null`) is reported once through the
routes covering infrastructure (the project's "Its tunnels' alerts" and
the organization's), or the fallback route, and again when an agent is back; so is one with checks that never
had an agent, once the delay has passed since it was made. A tunnel no
check uses never alerts.

**Verdicts.** A check run through a tunnel that had no agent for a
connection it tried, and failed, reads Not judged with cause
`tunnel_offline`: no incident, no streak, no change to uptime, and no retry
from another location, since every location goes through the same tunnel.
The run's page names the tunnel and shows what the run sent through it. A
run that failed for another reason stays failed.

For a job naming a tunnel, the runner starts a proxy on `127.0.0.1`,
open only with credentials of the job's own, and sends the job's connections
through it: the browser's (localhost included, on Chromium), the script's
`request` client and route fetches, anything reading `HTTPS_PROXY` in the
script's environment, and HTTP, multistep, TCP and SSL checks. It speaks
HTTP `CONNECT`, plain HTTP in absolute form and SOCKS5, and passes TLS
through unopened. DNS checks cannot use a tunnel. A session's browser
answers the proxy's credentials on every page, those of contexts a CDP
client creates included. On Firefox and WebKit, `localhost` and loopback
addresses go around the proxy, so reach a tunnel's loopback hosts with
Chromium.

The tunnel's page lists its agents, the connected ones and those that left
in the last 30 days (host name, version, address, sockets, key, its own
allowlist, the name it was started with), and its traffic: each job's
connections per target and outcome (`ok`, `refused`, `unreachable`,
`no_agent`, `timeout`) with how many, the bytes each way, how long they
lasted and the last error, linked to the run, check, suite run or session,
filtered by window, outcome and target, with totals. The same is
`GET /api/v1/orgs/{org}/projects/{project}/tunnels/{id}/streams`
(`outcome`, `kind`, `host`, `since`, `before`, `limit`), and
`ferricheck tunnels get office` prints the agents. Streams are kept 7 days. A
tunnel with an agent connected counts against the plan (2 on Free, 5 on Pro, 10 on
Team, 200 on Enterprise, ephemeral ones included); an agent past it is
refused with `429` and tries again later.

## A tunnel for one run

`ferricheck run --tunnel`, with no name, opens a tunnel from the machine
running the command for that run alone, so the location's runners reach an
app running there with nothing installed and no token kept:

- It reaches what the suite's config names in its `baseURL` and
  `webServer` entries (`localhost:3000`), and any `--tunnel-allow
  host:port`. Its agent runs inside the CLI with that same list as its own.
- The config's web servers start on that machine, as for a local run, or
  one already answering at its URL is used; the runners start none.
- It closes when the run ends, its key revoked and its streams kept for
  the run's page. One whose CLI died closes after an hour without an
  agent. It never alerts.

The key needs `suites:run`, which opens and closes a run's own tunnel.

## Operating tunnels

- Agents connect to `{FERRICHECK_URL}/tunnel/v1/socket` and runners to
  `/runner/v1/jobs/{job}/tunnel`; whatever sits in front of the control
  plane must pass WebSocket upgrades on both and keep idle connections open
  past 20 seconds.
- With several replicas, set `FERRICHECK_INTERNAL_URL` on each, as for
  sessions: a connection whose job reached one replica and whose agent
  another goes over a link between the two
  (`/internal/v1/tunnels/link`, a token sealed with
  `FERRICHECK_SECRET_KEY`), one per pair of replicas, carrying every
  connection between them.
- Each connection is flow controlled on its own at every hop, so a slow
  reader slows only its own connection, and nothing holds more than about
  1 MiB of it at a time.
- `FERRICHECK_MIN_TUNNEL_VERSION` refuses agents older than it with `426`
  and how to upgrade; each agent's row reads Outdated or Unsupported.
- The audit log records `tunnel.created`, `tunnel.updated`,
  `tunnel.agent_disconnected`, `tunnel_key.created`, `tunnel_key.revoked`,
  `tunnel.deleted` and `tunnel.closed`.
