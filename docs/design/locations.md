# Locations and runners

How ferricheck models where work runs, what each screen shows, and how the
server keeps one account of it. `DESIGN.md` holds the components and the
status vocabulary; `ARCHITECTURE.md` (Executing work, Private locations)
holds the claim and the health loop. This document is the product design
the two serve, and the plan for what is not built yet.

## The model

- **Location.** Where work runs from. A shared location is run by this
  server's operator for every organization; a private one belongs to one
  organization and runs inside its network. Checks, suites and sessions
  pick locations. The **slug** (shown as "ID") is its identity in the CLI,
  `deploy` files and the API, and it never changes: it is chosen at
  creation and renaming the location leaves it alone. Locations are
  organization-wide, not scoped to projects.
- **Runner.** A `ferricheck runner` process at a location. It connects out
  over HTTPS, says what it can do on every claim and heartbeat (job kinds,
  browsers, slots, labels, isolation) and takes work. Today a runner row
  is a credential: an admin adds it, it gets an `fcr_` token, and every
  process started with that token writes into the one row.
- **Location key** (phase 3). The secret runners join a location with. A
  location holds several named, revocable keys, one per deployment, and
  each process exchanges a key for a runner identity of its own when it
  registers, so fifty pods are fifty runners.
- **Tunnel.** Separate and unchanged: it lets a location's runners reach a
  private network without running work there. The empty locations list
  points to tunnels for "I only need to reach a few hosts".

"Pool" stays an operator word (signals, `/metrics`, KEDA); the UI says
location, and shows the pool as the Scaling card.

## Status

One vocabulary, computed on the server (`api/locations.rs`) and used by
every screen, the check form's picker and the alerts:

| Location | Runner | Meaning |
| --- | --- | --- |
| Online | Online | Called in within the last 2 minutes (a location: any runner did) |
| Offline | Offline | Called in before, not in the last 2 minutes |
| Never connected | Never connected | No call yet |
| Paused | Paused | Takes no work; wins over the others |
| | Revoked | Its token stopped working; listed for 30 days |

Outdated (older than the control plane) is a badge beside any status. An
offline location is red only when checks run there or its offline alert
is on (`attention` in the API); a location that never connected turns red
once the never-connected alert has gone out. Unused locations stay calm.

## What a location does when paused or deleted

**Pause** (`PATCH /locations/{id}` with `paused`): the scheduler moves the
location's schedules on without queuing anything, so nothing runs, nothing
is judged and nothing alerts; work already queued there is called off; the
claim offers its runners nothing, while they stay connected and finish
what they hold; work asked for there (Run now, tests, sessions, drafts,
suites, batches) is refused with `409 location_paused`. A check run from
all its locations skips the paused one and is refused only when every one
is paused. Retries never go to a paused location. Maintenance windows stay
the tool for "run but do not alert".

**Pause a runner** (`PATCH /runners/{id}`): the claim offers it nothing;
its heartbeats keep renewing what it holds. With today's shared tokens
that pauses every process on the token.

**Delete** (`DELETE /locations/{id}`) is soft. It is refused with `409`
while any check runs only there, naming up to five of them. Otherwise, in
one transaction: the location leaves every check (their schedules follow),
its current per-check state goes, its runners' tokens are revoked and
their connections closed, queued and held work is called off (sessions
end, drafts fail, suite units give up), and the row gets `deleted_at`.
Hourly rollups, suite runs, browser sessions and runs keep pointing at it,
so reports and history still name it (`GET /locations?deleted=true`), and
its slug is free for a new location. Those references no longer cascade,
so a stray hard delete fails at commit instead of erasing reports.

## Health and history

- A runner calling in after two minutes of silence, or for the first
  time, opens a row in `runner_connections`; the location health loop
  (every 30 seconds, `FOR UPDATE SKIP LOCKED`) closes the row of a runner
  silent for two minutes, at the time it was last heard from. The runner
  page lists the last 30 days and the share of the last week it was
  connected.
- The offline alert covers two cases: runners that went silent for the
  location's delay, and a location with checks whose runners never
  connected, once the delay has passed since it was made. A runner calling
  in sends the recovery. Paused and deleted locations are never reported.
- Events, each published inside the transaction that caused it:
  `runner.updated` with `change` of `created`, `connected`,
  `disconnected`, `paused`, `resumed`, `renamed` or `revoked`, and
  `location.updated` with `created`, `updated`, `paused`, `resumed`,
  `deleted`, `offline` or `recovered`. The web app refreshes its location
  queries on both, so pages turn live without a reload. Shared locations
  publish nothing, since their events belong to no organization.

## Screens

```
Settings
  Locations                       /settings/locations
    <location>                    /settings/locations/$locationId            Checks tab
      Runners                     /settings/locations/$locationId/runners
      Queue                       /settings/locations/$locationId/queue
      Scaling                     /settings/locations/$locationId/scaling
      Settings                    /settings/locations/$locationId/settings
      <runner>                    /settings/locations/$locationId/runners/$runnerId            Runs tab
        Capabilities              /settings/locations/$locationId/runners/$runnerId/capabilities
        Connections               /settings/locations/$locationId/runners/$runnerId/connections
      Add a runner                /settings/locations/$locationId/runners/new
```

- **Locations.** One line above the cards for any location that stopped
  running checks. Then Private locations (yours, with New location) and
  Shared locations, each a bare table: status, name, ID, region, runners
  online, checks, queued. Over eight private locations, a search and a
  status filter appear, kept in the URL. New location is a dialog (name,
  ID prefilled from the name, region, the sandbox switch) that lands on
  Add a runner.
- **A location** is a detail page (DESIGN.md). Above its tabs: the header
  (status, ID with copy, region, checks, isolation, and Add a runner), the
  one condition worth a line (paused, offline, never connected, outdated
  runners, or work no runner here can run) and four numbers; a location
  with no runner shows one empty state in place of the numbers. Tabs:
  Checks, the default (the checks that run here, marking those that run
  nowhere else); Runners (revoked ones last, each with a menu to rename,
  pause or resume, and revoke); Queue (the waiting work by what it needs);
  Scaling (the autoscaler signal with its URL for KEDA, and the warm floor
  with its time zone and windows); Settings (name and region with the ID
  read-only, isolation, the offline alert and TLS defaults). Pause and
  delete act on the whole location, so they sit in the header's menu on
  every tab; delete shows the checks that block it instead of a confirm
  button. Shared locations have no Runners, Scaling or Settings.
- **A runner** is a detail page too: status, version, platform and
  connection time; pause and a menu to rename and revoke; the one
  condition (revoked, paused, waiting to connect, outdated with how to
  upgrade); four numbers. Tabs: Runs (its recent runs), Capabilities and
  Connections.
- **Add a runner** is a page, not a dialog (DESIGN.md says why): name and
  token, options that rewrite the commands (jobs and browsers at once,
  labels, private addresses, the sandbox runtime and job image), install
  commands for Docker, Compose, Kubernetes, a Linux service and the binary
  with the token filled in, and a connection card that turns from waiting
  to connected when the runner calls in, from the `runner.updated` event
  with a poll behind it. The image comes from `FERRICHECK_RUNNER_IMAGE` on
  the control plane and the job image from its `FERRICHECK_SANDBOX_IMAGE`.
- **The check form's picker** lists your private locations, then shared
  ones, each with its status, and says under it when a picked location is
  paused or has no runner online.

Members see locations, their checks and runner counts; the queue is for
owners and admins, and runners and settings say who can change them.

## API

Under `/api/v1/orgs/{org}`:

- `GET /locations` (`?deleted=true` adds deleted ones), `GET /locations/{id}`,
  `POST /locations`, `PATCH /locations/{id}` (`paused` added), `DELETE
  /locations/{id}`.
- `GET /locations/{id}/checks`, `/queue`, `/signals`, `/install`.
- `GET /locations/{id}/runners` (`?revoked=true` adds the last 30 days'),
  `POST /locations/{id}/runners`.
- `GET`, `PATCH` (`name`, `paused`) and `DELETE /runners/{id}`, `GET
  /runners/{id}/connections`.
- `GET /runs?runner=`.

`Location` gains `status`, `attention`, `checks`, `exclusiveChecks`,
`pausedAt`, `createdAt` and `deletedAt`; `Runner` gains `status`,
`locationId`, `connectedAt`, `pausedAt` and `revokedAt`. All additive.
Deleting a location changed meaning: it is soft and refused while a check
runs only there, where it used to cascade.

## What others do, and what we took

From Checkly, Datadog, Grafana, New Relic, Uptrends, GitHub Actions,
GitLab, Buildkite and Sauce Connect (researched October 2026):

- Create first, then copy-paste install per platform with the secret
  filled in, and a live connected moment instead of "refresh the page"
  (GitHub, GitLab, Datadog; Checkly says to refresh).
- Several named, revocable keys per group for overlap rotation, exchanged
  at registration for a per-process credential (Checkly allows two keys,
  Buildkite many; Buildkite and GitHub mint per-agent credentials).
- Time-based statuses with written thresholds and a never-connected state
  (GitLab: online, offline, stale, never contacted; Buildkite tells a
  graceful disconnect from a lost one).
- Health with alerts, including never connected and outdated (Checkly,
  Datadog's default monitors).
- Pause distinct from stop and delete, graceful by default (Buildkite).
- Pruning dead runner rows (GitHub after 14 days, GitLab stale after 7).
- Deleting a location stops its runners and refuses while checks depend
  on it, rather than leaving job managers running (New Relic's gap).

Not taken: per-location access by project (GitHub runner groups, Datadog
viewer and editor), one-job ephemeral runners with a controller (the
sandbox gives per-job isolation), source CIDR allowlists on keys, and
dropping work silently at capacity (ours records "not run").

## Later phases

**Phase 3, keys and registration** (protocol 3): `location_keys`
(`fcl_`, named, optional expiry, labels merged into the runners that join
with them); `POST /runner/v1/register` exchanging a key and an `instance`
id kept in the work directory for a runner id and a session token renewed
by heartbeat; `paused` and `drain` in claim and heartbeat answers; `410`
for a removed runner or deleted location, so the process exits instead of
retrying a `401`; `goodbye` on SIGTERM, so Disconnected and Lost can be
told apart; runners offline for 7 days pruned (never legacy-token ones);
`fcr_` tokens keep working, and the UI stops minting them. Revoking a key
always blocks new registrations, with "also disconnect the runners that
joined with it" on by default. The UI was built for it: Add a runner's
first card becomes "Key" (create one, or use one you have) and the
commands carry `FERRICHECK_LOCATION_KEY`; the rest of the page, the
connection card and the runner list do not change. "Revoke" on a runner
becomes "Remove runner", and Runners gains a Keys card.

**Phase 4, routing, limits, versions, CLI**: label requirements on checks;
an approximate per-location concurrency cap; `FERRICHECK_MIN_RUNNER_VERSION`,
warning by default and refusing with `426` only when set; `ferricheck
locations` and `ferricheck runners` subcommands on the same API.
