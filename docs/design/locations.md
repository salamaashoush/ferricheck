# Locations and runners

How ferricheck models where work runs, what each screen shows, and how the
server keeps one account of it. `DESIGN.md` holds the components and the
status vocabulary; `ARCHITECTURE.md` (Executing work, Private locations)
holds the claim, registration and the health loop. This document is the
product design the two serve.

## The model

- **Location.** Where work runs from. A shared location is run by this
  server's operator for every organization; a private one belongs to one
  organization and runs inside its network. Checks, suites and sessions
  pick locations. The **slug** (shown as "ID") is its identity in the CLI,
  `deploy` files and the API, and it never changes: it is chosen at
  creation and renaming the location leaves it alone. Locations are
  organization objects, managed by its admins; a private one runs the
  work of every project or of the projects chosen for it (Projects, below).
- **Runner.** One `ferricheck runner` process at a location. It connects
  out over HTTPS, says what it can do on every claim and heartbeat (job
  kinds, browsers, slots, labels, isolation) and takes work. Runners appear
  by themselves when they register; nobody creates them by hand. Its name
  is its hostname unless `FERRICHECK_RUNNER_NAME` says otherwise, and the
  `instance` id it keeps in its work directory makes a restart the same
  runner. Runners added by hand before keys (an `fcr_` token every process
  started with it shares) keep working; the API still makes them, marked
  deprecated, and the UI no longer does.
- **Location key.** The secret runners join a location with (`fcl_`). A
  location holds several named, revocable keys, one per deployment, each
  shown once and then by its last four characters, with an optional
  expiry fixed at creation and labels every runner joining with it
  carries. Each process exchanges the key for a runner identity of its own
  when it registers, so fifty pods are fifty runners.
- **Tunnel.** Separate: it lets a location's runners reach a private
  network without running work there, through an agent with one of its
  keys (`tunnels.md`). The empty locations list points to tunnels for "I
  only need to reach a few hosts".

"Pool" stays an operator word (signals, `/metrics`, KEDA); the UI says
location, and shows the pool as the Scaling card.

## Status

One vocabulary, computed on the server (`api/locations.rs`) and used by
every screen, the check form's picker and the alerts:

| Location | Runner | Meaning |
| --- | --- | --- |
| Online | Online | Called in within the last 2 minutes (a location: any runner did) |
| Offline | | Called in before, not in the last 2 minutes |
| | Disconnected | Said goodbye when it stopped |
| | Lost | Went silent for 2 minutes without saying goodbye |
| Never connected | Never connected | No call yet (a runner: only one added by hand) |
| Paused | Paused | Takes no work; wins over the others |
| | Draining | Online, asked to stop: takes no work, finishes its jobs, exits |
| | Removed | Removed, with its key or with its location; listed for 30 days |

Outdated (older than the control plane) is a badge beside any status;
Unsupported (older than the operator's `FERRICHECK_MIN_RUNNER_VERSION`,
so refused work) is the same badge in red. An
offline location is red only when checks run there or its offline alert
is on (`attention` in the API); a location that never connected turns red
once the never-connected alert has gone out. Unused locations stay calm.

## Projects a location runs

A private location is infrastructure inside someone's network, and one
inside a production network should not run every project's code. So it
has a **Projects** setting: every project (the default), or chosen
projects. A shared location always runs every project's work.

- A project left out does not see the location in its check form, test
  panel, recordings, drafts or project settings, and the server refuses it
  wherever work names a location: a check created, edited or deployed, a
  test, Run now at that location, a batch, a suite run, a session or a
  draft, each with the location's name ("Card vault is not granted to
  Web"). A suite run that names no location picks only among the ones its
  project may use.
- The claim never offers a runner work of a project its location does not
  run, whatever queued it there. Such work is settled as not run after the
  same 30 seconds as work no runner can run, with why, so a row that
  slipped past the API shows rather than waits.
- **Narrowing** the grant while checks of a project it would leave out run
  there is refused with `409`, naming each project and its count of checks
  there, the way deleting a location in use is refused. Locations are
  never taken off checks silently. Once it goes through, the left-out
  projects' work queued, offered or running there is called off, since the
  grant says this network no longer runs their code.
- **Moving checks** into a project the location does not run is refused in
  the move's plan, naming the location; the dry run says so.
- **A deleted project** keeps its row in the grant while it can be
  restored, out of every list meanwhile; a restore brings back the grant
  it had. Setting the grant while it is deleted changes only the live
  projects' rows. A project deleted while the location ran every project
  has no row, so limiting the location then leaves it out on restore, and
  is refused while its checks would come back to the location. The purge
  takes the row with the project.
- A grant may name no project, for a location being set up before anyone
  runs there.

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

**Pause a runner** (`PATCH /runners/{id}`): the claim offers it nothing
and its answers say `paused`, so the process stops claiming; its
heartbeats keep renewing what it holds, and the one in flight answers at
once when it is paused or resumed. A runner added by hand pauses every
process sharing its token.

**Drain a runner** (`POST /runners/{id}/drain`): it is offered nothing,
its answers say `drain`, and the process finishes its jobs, says goodbye
and exits 0, so its orchestrator may start a replacement. Only a runner of
protocol 3 or later knows to; an older one is refused with `409`.

**Remove a runner** (`DELETE /runners/{id}`): its next call is answered
`410 Gone` with the reason and the process exits instead of retrying; the
jobs it held go to another runner once their leases lapse. A process
holding a key that still works can register again, as a new runner.

**Revoke a key** (`DELETE /locations/{id}/keys/{key}`): no runner can
register with it again. With `?disconnect=true`, which the UI offers on
by default, the runners that joined with it are removed too, as after a
leak; without it they keep working, which makes rotation painless: create
a second key, roll it out, revoke the first.

**Delete** (`DELETE /locations/{id}`) is soft. It is refused with `409`
while any check runs only there, naming up to five of them. Otherwise, in
one transaction: the location leaves every check (their schedules follow),
its current per-check state goes, its runners are removed (each told
`410` on its next call) and their connections closed, its keys are
revoked, queued and held work is called off (sessions end, drafts fail,
suite units give up), and the row gets `deleted_at`.
Hourly rollups, suite runs, browser sessions and runs keep pointing at it,
so reports and history still name it (`GET /locations?deleted=true`), and
its slug is free for a new location. Those references no longer cascade,
so a stray hard delete fails at commit instead of erasing reports.

## Health and history

- A runner calling in after two minutes of silence, after a goodbye, or
  for the first time, opens a row in `runner_connections`; `goodbye`
  closes it at once, and the location health loop (every 30 seconds, `FOR
  UPDATE SKIP LOCKED`) closes the row of a runner silent for two minutes,
  at the time it was last heard from. The runner page lists the last 30
  days and the share of the last week it was connected.
- The same loop prunes runners that registered with a key and have been
  offline for 7 days (`FERRICHECK_RUNNER_PRUNE_DAYS`), and removed ones
  after their 30 days listed. Runners added by hand are never pruned. A
  location whose keys were ever used never reads Never connected again.
- The offline alert covers two cases: runners that went silent for the
  location's delay, and a location with checks whose runners never
  connected, once the delay has passed since it was made. A runner calling
  in sends the recovery. Paused and deleted locations are never reported.
- Events, each published inside the transaction that caused it:
  `runner.updated` with `change` of `created`, `registered`, `connected`,
  `disconnected`, `paused`, `resumed`, `draining`, `renamed`, `removed` or
  `pruned`, and `location.updated` with `created`, `updated`, `paused`,
  `resumed`, `deleted`, `offline`, `recovered`, `key_created` or
  `key_revoked`. The web app refreshes its location queries on both, so
  pages turn live without a reload. Shared locations publish nothing,
  since their events belong to no organization.

## Screens

```
Locations (sidebar)               /$org/locations   (a project's: /$org/$project/locations)
  <location>                    /$org/locations/$locationId            Checks tab
    Runners                     /$org/locations/$locationId/runners
    Keys                        /$org/locations/$locationId/keys
    Queue                       /$org/locations/$locationId/queue
    Scaling                     /$org/locations/$locationId/scaling
    Settings                    /$org/locations/$locationId/settings
    <runner>                    /$org/locations/$locationId/runners/$runnerId            Runs tab
      Capabilities              /$org/locations/$locationId/runners/$runnerId/capabilities
      Connections               /$org/locations/$locationId/runners/$runnerId/connections
    Add a runner                /$org/locations/$locationId/runners/new
```

- **Locations** is a section of its own in the sidebar, a list page at
  the wide width, not a setting. One line above the tables for any
  location that stopped running checks. Then Private locations (yours, New
  location beside the H1) and Shared locations, each a table: status, name, ID, region, the
  projects it runs (Every project, or the chosen ones beside a lock),
  runners online, checks, queued. Over eight private locations, a search and a
  status filter appear, kept in the URL. New location is a dialog (name,
  ID prefilled from the name, region, the sandbox switch) that lands on
  Add a runner.
- **A location** is a detail page (DESIGN.md). Above its tabs: the header
  (status, ID with copy, region, checks, isolation, "Limited to" its
  projects when it is, and Add a runner), the
  one condition worth a line (paused, offline, never connected, outdated
  runners, or work no runner here can run) and four numbers; a location
  with no runner shows one empty state in place of the numbers. Tabs:
  Checks, the default (the checks that run here, marking those that run
  nowhere else); Runners (removed ones last, each with the key it joined
  with and a menu to rename, pause or resume, drain and stop, and remove);
  Keys (each key as `fcl_…` and its last four characters, its labels,
  runners, last use and expiry; Create key opens a dialog that reveals the
  new key once, and Revoke asks with "also remove the runners that joined
  with it" checked); Queue (the waiting work by what it needs);
  Scaling (the autoscaler signal with its URL for KEDA, and the warm floor
  with its time zone and windows); Settings (name and region with the ID
  read-only, Projects as two radio cards, Every project and Chosen
  projects, the second listing the organization's projects to tick with
  each one's checks here, then isolation, concurrency, the offline alert
  and TLS defaults).
  With a cap, the Running number reads "N of cap", the condition line says
  when the cap is reached with work waiting, and Queue marks that work as
  held by the cap. With a minimum runner version, the header names it and
  the condition line counts the runners it refuses. Pause and
  delete act on the whole location, so they sit in the header's menu on
  every tab; delete shows the checks that block it instead of a confirm
  button. Shared locations have no Runners, Keys, Scaling or Settings,
  and Keys and Queue are for owners and admins.
- **A runner** is a detail page too: status, hostname, version, platform,
  the key it joined with and connection time; pause and a menu to rename,
  drain and stop, and remove; the one condition (removed, draining,
  unsupported or outdated with how to upgrade, paused, waiting to
  connect, lost); the minimum version, when the operator set one; four
  numbers. Tabs: Runs (its recent runs), Capabilities and Connections.
- **Add a runner** is a page, not a dialog (DESIGN.md says why). Its
  first card is the Key: create one (named `default` first), revealed once
  and filled into every command, or use one the location has, preselected
  when there is one, with the commands reading `FERRICHECK_LOCATION_KEY`
  from where they run. Then options that rewrite the commands (jobs and
  browsers at once, labels, private addresses, the sandbox runtime and job
  image), install commands for Docker, Compose, Kubernetes (the key from a
  Secret, two replicas, each a runner), a Linux service and the binary,
  each keeping its work directory so a restart is the same runner, and a
  connection card that names the runner that joined with the key, from the
  `runner.updated` event with a poll behind it. The image comes from
  `FERRICHECK_RUNNER_IMAGE` on the control plane and the job image from its
  `FERRICHECK_SANDBOX_IMAGE`.
- **The check form's picker** lists the private locations its project may
  use, then shared ones, each with its status, and says under it when a picked location is
  paused, has no runner online, or has no runner carrying every label the
  check's Runner labels field asks for. It is help text, never a refusal:
  a runner may join later.

Members see locations, their checks and runner counts; the queue is for
owners and admins, and runners and settings say who can change them.

## API

Under `/api/v1/orgs/{org}`:

- `GET /locations` (`?deleted=true` adds deleted ones), `GET /locations/{id}`,
  `POST /locations`, `PATCH /locations/{id}` (`paused` added), `DELETE
  /locations/{id}`.
- `GET /locations/{id}/checks`, `/queue`, `/signals`, `/install`.
- `GET` and `PUT /locations/{id}/grant` (`{ allProjects, projects }`,
  projects by slug or id), and `GET /projects/{project}/locations`, the
  locations a project may use.
- `GET /locations/{id}/runners` (`?revoked=true` adds the last 30 days'
  removed ones), and `POST /locations/{id}/runners`, deprecated: it makes a
  runner with an `fcr_` token of its own.
- `PATCH /locations/{id}` takes `maxRunning`, the most jobs the
  location's runners hold at once (`null` removes it).
- `GET`, `PATCH` (`name`, `paused`) and `DELETE /runners/{id}`, `POST
  /runners/{id}/drain`, `GET /runners/{id}/connections`.
- `GET` and `POST /locations/{id}/keys` (`name`, `labels`, `expiresAt`;
  the token is in the answer once), `DELETE /locations/{id}/keys/{key}`
  (`?disconnect=true` removes its runners too).
- `GET /runs?runner=`.
- Checks take `runnerLabels`, copied onto their jobs, in the API, `deploy`
  files and tests of unsaved definitions.

The runner protocol (3) adds `POST /runner/v1/register` with the key,
`{ instance, name, hostname, version, protocol, capabilities }`, answered
`{ runnerId, sessionToken, sessionTtlMs }`; `fcs_` session tokens that
expire after 10 minutes without a heartbeat, a heartbeat in their second
half answering with the next; `paused` and `drain` in claim and heartbeat
answers; `410 Gone` with the reason for a removed runner, a revoked key's
runners and a deleted location's; and `POST /runner/v1/goodbye`. With
`FERRICHECK_MIN_RUNNER_VERSION` set, register and claim answer an older
runner `426` with the minimum and how to upgrade; the runner finishes
its jobs and exits instead of retrying.

`Location` gains `status`, `attention`, `checks`, `exclusiveChecks`,
`keys`, `pausedAt`, `createdAt` and `deletedAt`; `Runner` gains `status`,
`locationId`, `hostname`, `registered`, `keyId`, `keyName`, `connectedAt`,
`pausedAt`, `drainAt` and `revokedAt`. Later, `Location` gained
`maxRunning`, `running`, `runnerLabels` (each distinct set its runners
carry), `unsupportedRunners`, `minRunnerVersion` and `grant`
(`allProjects`, the chosen `projects` the caller reaches, and
`hiddenProjects` counting the rest); `Runner`
`versionStatus` (`current`, `outdated`, `unsupported`); a queue row
`capped`. All additive. Deleting a location
changed meaning: it is soft and refused while a check runs only there,
where it used to cascade. `runnersTotal` counts processes now, not
credentials, so the signal's `workers` is right for autoscaled pods.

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

- Runners limited to chosen repositories or projects (GitHub runner
  groups, GitLab project runners), taken as a location's Projects.

Not taken: viewer and editor roles per location (Datadog), since
locations stay the organization admins'; one-job ephemeral runners with a
controller (the sandbox gives per-job isolation); source CIDR allowlists
on keys; and dropping work silently at capacity (ours records "not run").

## Routing, limits and versions

- **Runner labels on checks.** A location whose runners sit in networks
  that reach different targets routes each check with `runnerLabels`: its
  jobs require them, as a suite's do, and only a runner carrying every
  one takes them. Work no runner at its location can run is recorded as
  not run 30 seconds after it falls due, as before.
- **A concurrency cap.** `maxRunning` bounds the jobs a location's
  runners hold, offered or leased. The claim takes what the cap leaves
  (`location_room`) without locking the location, so two claims at once
  may pass it by one claim's batch: locking would make every claim at a
  busy shared pool wait on the others, and a monitor gains nothing from
  an exact count.
- **A minimum runner version.** Unset, nothing is refused and older
  runners read Outdated. Set, older runners are refused with `426` on
  register and claim and read Unsupported, and the outdated alert says
  they take no work. A refused runner at a private location stops its
  owner's monitoring, which is why it is the operator's choice.
- **The CLI.** `ferricheck locations list`, `ferricheck locations projects
  <location> [--all | --project ...]`, `ferricheck locations keys
  list|create|revoke <location>` and `ferricheck runners
  list|pause|resume|drain|remove`, on the same API, with the CLI's usual
  `--output json`.
