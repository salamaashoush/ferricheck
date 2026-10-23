# One execution platform: monitoring, CI suites, agent sessions and tunnels

ferricheck runs synthetic checks on workers that pull jobs from the control
plane. This document extends that one system so the same workers, the same
queue and the same results model also run whole test suites from CI
(Playwright-style JS/TS specs and Cucumber features alike), host browser
sessions for AI agents and people, and reach applications behind a firewall
or on a laptop through tunnels. The workers can be the customer's own
machines or ones ferricheck operates.

The three reports beside this file are the evidence:

- `market-and-technology.md`: grids, execution clouds, test orchestration,
  pull-based CI agents, tunnels and isolation, with 25 lessons.
- `current-execution-model.md`: how ferricheck executes work today, cited to
  the code, with the friction points for unification.
- `ferridriver-capabilities.md`: what ferridriver offers for remote suites,
  BDD, remote browsers and proxies, and what it lacks.

## Principles

1. **One queue, one worker protocol, one results store.** A check run, a
   slice of a CI suite and a browser session are all jobs a worker claims
   from the same queue, under the same leases, credentials and
   cancellation. Nothing gets a second scheduler or a second runner binary.
2. **The test is the unit of record, for every kind of work.** A browser
   check's run, a CI suite's run and an agent's recorded session all
   produce test results under a stable test identity, so flake, duration
   history, quarantine and the run page are one implementation.
3. **Workers are pools with capabilities, wherever they run.** A location
   becomes a pool: a named set of workers that advertise what they can do.
   ferricheck-operated pools and customer pools differ only in who owns
   them and how jobs are isolated.
4. **Traffic to private networks goes through tunnels owned by a project,
   scoped at both ends.** A private location (a worker inside the network)
   and a tunnel (an agent inside the network that only forwards traffic)
   are the two ways in, and a job names which it needs.
5. **ferridriver does the testing; ferricheck schedules, ships, connects and
   remembers.** Anything about running tests (listing, selecting, sharding
   rules, reporting, merging, proxies) is a ferridriver feature first, so a
   developer gets the same behaviour locally.

## The model

### Pools and workers

A pool is today's `locations` row, renamed in meaning but not in table:
public pools are ferricheck-operated and serve every organization, private
pools belong to one. A worker (today's runner) belongs to one pool and, when
it claims, advertises its capabilities:

- the job kinds it runs (`check`, `suite`, `session`, `tunnel`),
- browsers and versions it has, the ferridriver version, OS and
  architecture,
- free slots per resource (browser slots, CPU slots), not one global
  concurrency number,
- labels the operator sets (`gpu`, `region:eu`, `network:corp`),
- its isolation mode: `process` (a trusted, customer-owned machine) or
  `sandbox` (a fresh container or microVM per job, required on public
  pools for customer code).

A job carries requirements: kind, browser, labels, isolation. The claim
query hands a worker only jobs whose requirements it satisfies and for which
it has a free slot of the right resource, so a worker never takes browser
work it cannot start (today it does, and the lease runs while the job waits
locally). A requirement no worker in the pool has ever advertised fails the
job shortly after it falls due instead of leaving it queued: 30 seconds
later, so a worker restarting has time to advertise again, and in one sweep
rather than in every path that queues work.

### Jobs

`jobs` stays the single queue. Kinds become:

- `check`: one run of a monitor (today's `run`), plus `trial` for an unsaved
  definition (kept as a flag on the job, not a kind, since it runs the same
  executor and only stores its result differently),
- `suite`: one unit of a suite run, a group of tests to run together,
- `session`: a long-lived browser session (today's `recording`, plus agent
  sessions and remote browsers for CI),
- `explore` stays until drafts move onto sessions, then folds into them.

Every job gets three fields it lacks today: `priority` (monitors above
interactive sessions above CI, so a CI burst never delays a monitor),
`deadline` (a monitor run that cannot start within its interval is dropped
and recorded as not run; a CI unit waits; a session request that cannot be
met within seconds is refused), and `requirements`.

Assignment becomes offer, acknowledge, lease. The claim marks jobs
`offered` to the worker; the worker acknowledges each one it starts, which
turns the offer into a lease; an offer not acknowledged within a few seconds
returns to the queue. Leases are renewed by an explicit heartbeat, not by
the next claim, so a worker busy with a 20-minute suite unit does not have
to keep polling, and a lost lease is distinguished from a slow claim. The
`attempt` counter splits into two: `attempt` (retries the check or test
asked for) and `delivery` (how many times the platform had to hand the work
out), so a dead worker never consumes a test's retry.

Cancellation is pushed: the control plane publishes `job.cancel` on the
events hub, the worker's open heartbeat stream delivers it, and the worker
escalates SIGTERM then SIGKILL within a bound. Pull on the next heartbeat
stays as the fallback.

Fairness: the claim orders by priority, then by the organization that has
the fewest running jobs in this pool, then by deadline, so one tenant's
thousand-test suite shares a public pool with everyone else's monitors.

### Credentials

Three tiers, after GitHub Actions and Buildkite:

- the worker's registration token (today's runner token), which can only
  register and claim,
- a short-lived session token per worker process, rotated on heartbeat,
- a job token minted per job, the only credential code on the worker sees.
  It can upload that job's artifacts, stream that job's events and fetch
  that job's bundle, nothing else.

CI clients authenticate with an API key today and with OIDC federation
(GitHub Actions, GitLab, Buildkite id tokens exchanged for a short-lived
ferricheck token bound to the repository and branch) next, so no long-lived
secret sits in CI. Secrets for a suite run are released by those claims
(this repository, this branch, this environment), not by possession of a
key.

### Results

One store for every kind of work:

- `runs` keeps its meaning for monitors (a check at a location at a time)
  and loses the assumption that one run is one test: its tests move to
  `test_results`.
- `suite_runs` is the parent of a CI run: the project, the commit, branch
  and CI build identity (idempotent: the same build id and attempt return
  the same suite run), the environment, the tunnel, the verdict and its
  timing. `suite_units` are its claimable groups, each one `suite` job.
- `tests` is the stable identity of a test: project, suite source, the
  ferridriver `stableId` (file relative to the config root, title path,
  project). A browser check's script gets the same identity for its tests.
- `test_results` holds one row per test per attempt per run, whichever kind
  of run it belongs to: status, duration, error, the worker and pool,
  artifacts, and the trace steps already parsed by the runner.

Flake, quarantine and duration history read `test_results` for every kind
of work. A test is flaky in a run when one attempt failed and a later one
passed (today's monitor definition), and flaky across runs when the same
commit saw both outcomes. Quarantine marks a test whose result never fails
a suite or opens an incident while it keeps running and reporting.
Duration history feeds the suite scheduler.

Artifacts are written by workers straight to object storage through
presigned URLs the job token obtains, in parallel and streaming as tests
finish, not as one buffered upload at the end. The local file store keeps
working for single-binary installs through the same interface.

## Suites

### Shipping code

A CI run ships the suite, not a description of it. The CLI
(`ferricheck run`) builds a content-addressed manifest of the files the run
needs: specs or features and step files, everything they import, the
ferridriver config layers and the files they reference. The control plane
answers which blobs it lacks, the CLI uploads only those, and the run refers
to the manifest's digest. Workers cache blobs by digest, so a second run of
the same suite downloads only what changed, and a hundred workers starting
the same run fetch each blob once from object storage.

Two improvements move this from source trees to bundles, both in
ferridriver: a `ferridriver bundle` command that bundles specs and steps once
into a portable artifact (bundled source, source map, test manifest) and
`test --from-bundle` to run it. With those, CI uploads one bundle instead of
`node_modules`, and the bytecode cache key stops depending on absolute paths
and mtimes. Until then the manifest includes `node_modules` files, which
content addressing deduplicates across runs.

Browsers are not shipped. A worker carries the browsers matching its
ferridriver version and advertises them; a run asks for a ferridriver
version range, and the claim matches it.

### Listing and grouping

Before anything is queued, the CLI asks ferridriver to list the run's tests
(`ferridriver test --list --format json`, `ferridriver bdd --list --format
json`), each with its `stableId`, file and line, tags, project and
`groupKey`: the serial group, `describe.serial` block or `@serial` feature
that must run in one worker. BDD scenarios and examples rows are tests like
any other, because ferridriver already runs them as test cases in the same
runner; the only BDD-specific part of the grid is that listing reports
undefined and ambiguous steps as errors before anything runs.

The control plane groups tests into units: each `groupKey` group stays
whole, and the rest are packed by duration history (longest first, units
sized to a target duration so a worker has neither one huge unit nor a
thousand tiny ones). Tests with no history get the median of their file.

### Running units

Units are a dynamic queue, not static shards. Workers lease units as they
free up, longest first, so the run finishes when the work runs out rather
than when the unluckiest shard does. A worker runs a unit with
`ferridriver test --test-list <file> --reporter stream`: the selection is by
`stableId`, and the stream reporter writes each event as a line the worker
forwards over the job's event stream as it happens. The control plane
records test results as they arrive, so the run page and the CLI show
progress live and a failure is visible minutes before the run ends.

Retries happen in place: a failing test is retried by ferridriver in the
same worker, as configured, and every attempt is recorded. Only a lost
worker moves work: the unit's lease lapses, the tests without a final
result go back to the queue as a new unit, and the delivery counter rises,
not the attempt counter.

Fail-fast stops handing out units after the run's `maxFailures`, and
cancels running ones through the pushed cancel. The CLI's exit code is the
run's verdict: passed, failed, or not judged (a platform error that
exhausted its redeliveries), so CI can tell "your tests failed" from "the
grid failed".

A worker keeps one ferridriver process alive across the units it leases
from the same run, as the Buildkite Test Engine pool does, once ferridriver
can take further assignments on stdin; until then it starts one process per
unit, which ferridriver's 60 ms startup makes affordable.

### Reports

The CLI streams live progress, then writes JUnit, JSON or a ferridriver blob
locally on request (`--reporter junit=results.xml`), built from the merged
results, so CI annotations and test tabs work unchanged. The merged blob is
also what `ferridriver show-report` opens locally. The web app shows suite
runs, their tests with attempts, traces and screenshots per attempt, flaky
and quarantined tests, slowest tests, and the duration trend per test.

### As built

Suites landed as described above, with these differences:

- The worker has ferridriver write its stream to a file in the unit's
  scratch space and follows it, rather than reading an inherited file
  descriptor: handing the child a descriptor needs code between fork and
  exec, which the workspace forbids, and a file loses nothing when the
  worker reads late.
- ferridriver's events name a test by file and titles, not `stableId`; the
  worker matches each event to its unit's listing (project, file, title
  path, repeat index) and forwards the id beside the untouched event.
- The listing travels as a blob like the files, so starting a run of ten
  thousand tests is a small request; blobs go up and come down many to a
  request, as packs, rather than one request each.
- A job token reads any blob of its organization by digest, not only its
  manifest's: content addressing makes the digest a capability, and checking
  membership would mean a row per file per manifest.
- A worker builds one tree per manifest from its cache and shares it
  between units (and later runs of the same code), moving each unit's
  output elsewhere through ferridriver's config overrides; config layers
  outside the suite's directory are not shipped and do not apply.
- Runs ask for a browser and labels; a ferridriver version range is not
  matched yet. A unit holds one browser slot plus one for each further
  worker it was given, as far as the runner had them free when it started.
- The CI build id is the provider's per-job id (GitHub's run id and job), so
  a workflow's jobs each get a run; a job running two suites passes its own.
- Reports are ferridriver's `merge-reports` run by the CLI over the units'
  stored events, so the JUnit, JSON and blob files are the ones a local run
  writes.

### Monitors are one-test suites

A browser check stops being special: its script is a one-file suite run on a
schedule, its executor is the suite executor with one unit, and its tests
land in `test_results` under stable identities. What stays monitor-specific
is above the results (state per location, incidents, uptime rollups, SLA),
which reads the run's verdict exactly as today. A future "suite monitor"
(run this Cucumber feature set every 15 minutes) is then a schedule on a
suite source, not a new kind.

As built:

- The script still travels in the job rather than as a manifest, with the
  config the runner generates from the check (context, secrets, throttling,
  trace hosts, proxy, capture). What the check and a suite unit share is
  the executor's core: following the stream, matching events to listed
  tests, redaction, and each attempt's files.
- A check reports its tests with its result instead of in event batches,
  and the control plane writes them in the run's transaction, so the run,
  its verdict and its tests are recorded together. The capture policy needs
  the run's outcome first, so files are uploaded once it is known.
- ferridriver's retries are off for monitors: a check's retries stay the
  scheduler's, with its backoff and `retryElsewhere`, so each attempt is a
  run of its own. A monitor's attempts are grouped by the first run of their
  retry chain, and a test is flaky when an earlier attempt in the chain
  failed and a later one passed, platform redeliveries included.
- The test page keeps its suites address and reads a check's tests too,
  each retry chain one run.

### As built: visual comparisons

Screenshot assertions ride the same model: a comparison is a result of the
test attempt that made it, for suites and monitors alike.

- **ferridriver records them.** Each `toHaveScreenshot` and
  `toMatchSnapshot` writes a structured record on the attempt's outcome
  (`outcome.snapshots` in the blob and stream schemas: name, status, pixels
  differing, the thresholds used, and the expected, actual and diff images
  as Playwright-named attachments), which the HTML report shows as a
  comparison viewer. Under `--update-snapshots changed` a rewritten
  baseline is still reported with its diff, which is how a monitor records
  a change without failing.
- **Baselines can live in ferricheck**, per project, test, screenshot,
  browser, platform and branch, with the default branch as fallback, in
  the blob store by digest. A job fetches its own before ferridriver starts
  and points the screenshot path template at them; committed snapshots keep
  working for projects that keep them in the repository.
- **The worker keeps the images as blobs**, not artifacts: the same
  screenshot costs nothing twice, and approving one copies nothing.
- **Monitors adopt their first screenshot** as the baseline, and a check's
  policy decides whether a later change fails the run or is recorded for
  review.
- **Review is a decision on the baseline**, not on the run: approving
  rewrites the branch's baseline, the run's verdict stays as recorded, and
  `ferricheck run --visual-changes` decides what screenshots left to review
  do to CI. A branch's baselines merge into the default branch by an
  explicit call.

## Sessions

A session is a browser kept alive on a worker for someone outside the
worker to drive: a person recording a check, an agent automating a task, a
CI suite whose runner stays on the CI machine and only needs browsers, or a
person watching a run live. Today's recording relay is the seed: the worker
opens an outbound socket to the control plane, and any replica routes a
client to the replica holding that socket.

Generalized:

- A session job carries what kind of endpoint it exposes: the ferridriver
  session protocol (screencast, input, recorder, scripts), a CDP endpoint
  (for Playwright-compatible clients and agent frameworks), or an MCP server
  (ferridriver's tools scoped to that browser).
- The session map (session, worker, replica, endpoint) lives on the session
  row, as recordings already do; every replica proxies to the holder, and a
  worker reconnecting to another replica moves the session.
- Every session has an explicit release, an idle timeout and a hard limit,
  and counts against the organization's concurrent-session quota. Requests
  over the quota get 429, never a queue.
- Live view and human takeover are the session protocol's screencast and
  input, already built for recordings, offered on any session.

Remote browsers for CI use the same thing: `connectUrl` in the developer's
ferridriver config points at a session endpoint, so an existing suite runs
locally against browsers in a ferricheck pool, the way Selenium Grid and
Azure Playwright Workspaces serve CI. The suite runner remains the faster
path for large suites, and both share pools, quotas and tunnels.

### As built

Sessions landed as described above, with these differences:

- A session offers one endpoint, its kind, and is held to it: a `cdp`
  session has no MCP endpoint and the other way round, so a connect URL
  names one thing. The table is `browser_sessions`, since `sessions` holds
  sign-ins; recordings moved into it and `/recordings` stayed as an alias.
- ferridriver's session protocol is offered through the session's live
  view and recorder only; its scripts are not reachable from outside, and
  `explore` jobs have not folded into sessions yet.
- A `cdp` or `mcp` session's live view is the runner's own DevTools
  connection following the page opened last, not ferridriver's session
  host, which watches only pages of its own contexts.
- Streams share the runner's one socket, each flow controlled by credit,
  rather than one socket per client; tunnels can carry their streams the
  same way. Between replicas each client still gets a socket of its own.
- Admission refuses at once over the plan's quota, and otherwise waits up
  to five seconds for a runner to advertise a free browser before refusing;
  a session it lets through but no runner starts within 30 seconds ends.
- A session is bound to whoever started it: connecting, minting connect
  URLs and ending it take that person, that API key or a project admin;
  anyone in the project watches.
- Runners from before sessions advertise the `recording` kind and are never
  offered sessions; a recording in flight across the upgrade ends with its
  runner.

## Tunnels

A tunnel lets jobs on a pool reach hosts only a customer's network can
reach, without opening inbound ports. It is the same agent binary as a
worker, run in tunnel mode (`ferricheck tunnel --name office`), and a
machine can be both.

- The agent connects out to the control plane over several long-lived
  connections and multiplexes streams over them: WebSocket with a stream
  multiplexer first (works through every corporate proxy), QUIC later for
  throughput. Several agents with one name form a pool for availability.
- A tunnel belongs to one project. It carries an allowlist of hosts and
  ports enforced in the agent itself (and mirrored by the control plane), so
  a compromised control plane cannot reach outside it. Private and loopback
  ranges are refused unless listed. Every stream is logged with its job.
- A job names its tunnel. The worker running it starts a per-job proxy on
  loopback (HTTP CONNECT and SOCKS5, names resolved on the far side) and
  points the browser's context proxy and the script's HTTP client at it, so
  page traffic, `request` calls and route fetches all leave through the
  tunnel. TLS stays end to end; nothing is decrypted in between.
- Streams travel worker to control plane to tunnel agent, routed by the same
  session map that routes sessions: the replica holding the tunnel agent's
  connection is found from the tunnel row, and other replicas forward to it.
- A local developer's run gets a tunnel with no setup: `ferricheck run
  --tunnel` starts an ephemeral tunnel in the CLI process for that run only,
  scoped to the hosts the config's `baseURL` and `webServer` name, the way
  Playwright's `exposeNetwork` carries traffic back over the client's own
  connection.

A private location and a tunnel are complementary: a private pool runs the
whole job inside the network (no traffic crosses ferricheck), a tunnel lets
public pools and their scale reach in. Monitors, suites and sessions can use
either.

### As built

Tunnels landed as described above, with these differences:

- One stream multiplexer carries sessions and tunnels alike
  (`ferricheck_core::mux`): the session socket's framing and credit flow
  control, moved out of the session module, plus a `stream_connect` open and
  a raw-bytes data kind for TCP. A session's messages are byte for byte what
  runners already deployed send and expect, so no version was needed.
- The agent's own list is the guarantee. The agent enforces the tunnel's
  allowlist as the control plane sends it (and is told at once when it
  changes); against a control plane that lies about it, the agent's operator
  gives it a list of its own (`--allow`), and a connection must pass both.
  An ephemeral tunnel's agent always has one, the same list.
- A name spelled out in an entry may resolve to a private address, that
  being what a tunnel is for; `*` and address entries reach private,
  loopback and link-local addresses only through a range that lists them.
  The agent resolves once and dials only an address it checked.
- Routing reads `tunnel_agents`, one row per agent connection naming the
  replica that holds it and renewed while it lives, the tunnel's equivalent
  of a session's relay columns. Between replicas, one link per pair carries
  every connection rather than a socket per client, so opening a connection
  costs a message: 50 opened at once take about 8 ms each at the median
  across two replicas on one machine.
- Streams are recorded per job, target and outcome, with counts, bytes and
  durations, written every few seconds rather than a row per connection,
  at most 100 targets a job, and kept 7 days.
- The plan caps tunnels with an agent connected at once, ephemeral ones
  included, not tunnels made.
- The worker's per-job proxy also carries HTTP, multistep, TCP and SSL
  checks; DNS checks cannot use a tunnel. Behind `FERRICHECK_EGRESS_PROXY`
  the same proxy sends a browser job straight out under the runner's
  private-address policy, the upstream step 7 makes mandatory on public
  pools.
- A session's browser takes the proxy at launch, and a `DevTools`
  connection of the runner's own answers the proxy's credentials for every
  page, those of contexts a CDP client creates included: `ferridriver
  browser serve` takes no proxy of its own yet.
- Chromium is told to send loopback addresses through the proxy
  (`<-loopback>`); ferridriver does not do so on Firefox and WebKit, so a
  tunnel reaching `localhost` on its far side works for Chromium jobs, and
  other private hosts for every browser.
- `ferricheck run --tunnel` starts the config's web servers on the machine
  running it, one already answering being used, and the run's workers start
  none of their own.
- A runner from before tunnels says nothing about them, and a job naming a
  tunnel that one takes is recorded as a platform error rather than run
  without it.
- QUIC is not built; WebSockets carry everything.

## Isolation and operations

- **Customer workers** (`process` isolation) run jobs as processes, as
  today, under the customer's trust.
- **Public workers** run customer code (suites, scripts) in a fresh sandbox
  per job: a container with no network but the job's egress proxy on
  single-tenant hosts first, microVMs (Firecracker) when the operator runs
  them. One browser per job, one context per test; no browser is shared
  across organizations. Egress from a public sandbox goes through a proxy
  that refuses private ranges, so a public job cannot reach ferricheck's own
  network; this also closes the gap where browser checks ignore the private
  address rules today.
- **Autoscaling** reads queue depth per pool and requirement (exported as
  metrics and as an API), with scheduled minimums for monitoring pools so a
  burst never meets a cold pool.
- **Metering**: worker-seconds by pool for ferricheck-operated pools,
  concurrent slots for customer pools, and results counted for analytics.

### As built: sandbox isolation

Sandboxes landed as described above, with these differences.

- **Customer code is decided per kind.** Suites run their specs; sessions
  hand the browser to whoever drives them, over CDP, MCP or the live view,
  as freely as a script; every other job with a browser (browser checks,
  performance and accessibility audits, the AI author's look at a page)
  loads a page the organization picked, whose JavaScript reads `file://`
  URLs and opens sockets (WebRTC) no proxy setting covers. All of them need
  a sandbox on a public pool. HTTP, TCP, DNS, SSL and multistep checks run
  in the runner's own code under its private-address policy, so a process
  worker at a public pool still takes them.
- **The pool holds the rule, and the claim checks it.** Each pool has an
  isolation: `sandbox` on every public pool, never less through the API;
  private pools choose. A job running customer code takes its pool's
  isolation when queued, and again when the pool's changes, so the sweep of
  unrunnable work and the autoscaling signal read it from the job; the
  claim also checks the pool as it stands. The exception is `local`, the
  pool `serve --embedded-runner` registers, which requires what its runner
  gives: that runner lives in the control plane's process.
- **Docker or Podman through their command line**, not an API: the two take
  the same arguments for everything used, and the command line finds a
  remote daemon or Podman machine as the operator's own commands do. A
  `Backend` enum leaves the place for a microVM backend.
- **The container gets no credential at all**, not even the job token: the
  runner keeps every one, and files and events leave through it as for a
  process job. The job's directory is shared at the same path (a suite's
  tree read-only), and each ferridriver invocation is a `docker exec` of
  the image's `ferricheck-sandbox exec`, the job's values passed on standard
  input rather than a command line.
- **No network, and a bridge.** The container has `--network none`. Its main
  process listens on the container's loopback where the job's egress proxy
  is expected and carries each connection over its standard input and
  output, framed with the session and tunnel multiplexer; the runner hands
  every one to the job's proxy whatever the bridge names, since the bridge
  runs where the job could have replaced it. An internal Docker network
  would need the proxy reachable inside it, a container of its own per
  host; a Unix socket mounted in does not cross the VM of Colima or Docker
  Desktop, nor reach a remote daemon. A pipe works with all of them, and
  the same streams run the other way to reach a session's browser.
- **The deadline is the job's own limit plus a grace** (60 seconds by
  default): the check's timeout (30 seconds more for audits), the unit's,
  the session's. The bridge ends the container then and the runner removes
  it five seconds later. Scratch space is a sized tmpfs; the job's own
  directory, on the host, is measured every two seconds and the container
  killed past its limit, rather than held by a filesystem quota.
- Starting a container takes 66 to 139 ms (median 77) from asking Docker on
  Colima to the bridge listening, and removing it about 25 ms. A check that
  opens a blank page measured a median of 540 ms sandboxed and 573 ms as a
  process, the container starting before the run's own clock.
- Podman shares the code path but only Docker ran the end-to-end tests;
  rootless Podman's user namespace mapping is left to its defaults.
  Firecracker is not built.

### As built: OIDC for CI, autoscaling signals and metering

These three parts of operating pools landed as described in "Credentials"
and above, with these differences. Sandboxes and the egress proxy are not
part of this.

- **Trust policies belong to a project.** Each names a provider (GitHub
  Actions, GitLab CI, Buildkite, or any issuer with a discovery document),
  the issuer (fixed for GitHub and Buildkite, a self-managed instance's URL
  for GitLab), the audience, conditions on claims (exact or glob, all must
  hold), scopes, and the environments whose secrets it releases. A policy
  must pin whose pipeline a token comes from (the repository, project or
  organization claims of its provider) exactly or by a pattern with a fixed
  start, since a branch name alone matches anybody's pipeline. Scopes are
  limited to running and reading work and writing checks; never secrets,
  alerting, members or keys.
- **The exchanged token is an API key row**, bound to its policy and the
  verified claims and valid an hour, rather than a credential of a new
  kind, so rate limits, audit, idempotency and session ownership treat it
  as the key it acts as. Every request checks it against the policy as the
  policy stands then: narrowing, switching off or deleting a policy takes
  effect on the next request, and deleting one revokes its tokens.
- **Secrets are released by claims in two places.** Work started with an
  exchanged token (a suite run, a test, a check saved or deployed) may name
  only environments its policy releases. A suite run also keeps the claims,
  and each unit checks them against the policy again when a worker starts
  it, which is where secrets leave the control plane: a unit queued before
  the policy narrowed is not run. The project's and organization's own
  values are released as to any key.
- **Verification** reuses single sign-on's: the `openidconnect` verifier
  with asymmetric algorithms only, the issuer pinned to the policy's, the
  audience required (one audience only), expiry and issue time with a
  minute of skew, and `nbf` checked beside it. Keys are cached per process
  for an hour and fetched again when a token names an unknown key, at most
  every 30 seconds per issuer. An id token is not single use: GitLab hands
  one token to the whole job, and several commands in it exchange it.
- **The CLI** exchanges when given no API key: GitHub's request endpoint,
  `buildkite-agent oidc request-token`, or `FERRICHECK_ID_TOKEN` (GitLab's
  `id_tokens`, or any CI), with the control plane's URL as the audience. A
  token refused mid-run is exchanged again once.
- **The signal** is per pool and per requirement set (kind, resource,
  browser, labels, isolation): queued, offered and running jobs, the oldest
  queued age, free slots by resource on connected workers able to run it,
  the queued work none can run, and `desiredWorkers`, the workers that would
  run the scalable work at the pool's usual slots per worker, never below
  the schedule's `desiredMinimum`. A requirement no worker of the pool ever
  advertised does not count towards it, since more of the same workers would
  not help. Public pools' signals are for staff through the API and for
  anyone who can scrape `/metrics`.
- **Metrics are rendered from the database at each scrape** rather than
  kept as gauges, so a series whose work is gone disappears instead of
  reading zero for ever, and requirement series are capped at 16 per pool,
  the rest summed into one with kind `other`.
- **Metering accrues from job lifecycles.** A trigger stamps `finished_at`
  when a job leaves its queue or worker for good; the meter claims finished
  jobs with `FOR UPDATE SKIP LOCKED`, adds their worker time (from the lease
  that ran them to their end, split across hours) to `usage_hourly`, and
  marks them in one statement. A lapsed lease forgets its start, so only the
  delivery that ran a job is timed, and a job the platform failed is counted
  apart and never billed. Closing an hour writes its concurrency (peak and
  time-weighted slots per pool), the organization's peak of open sessions
  and its result counts, replacing an earlier close of the same hour. Slots
  are counted as jobs: a suite unit's extra workers are not recorded.
- **Plans** gain no new limit: the usage page measures sessions against the
  existing `max_sessions` beside the checks, browser checks and members it
  already showed.

## ferridriver changes this needs

In order of dependency, each useful on its own to a ferridriver user:

1. `test --list --format json` and `bdd --list --format json` with
   `stableId` (relative to the config root), file and line, title path,
   tags, project and `groupKey`; listing never starts web servers or
   browsers; `bdd --dry-run` matches steps and reports undefined and
   ambiguous ones.
2. `--test-id` and `--test-list` selection by `stableId`; `--shard` by
   `groupKey` and from an explicit assignment file; retries keep per-test
   settings.
3. A `stream` reporter writing blob wire events line by line to stdout, a
   file descriptor or a socket, attachments by path.
4. Merge by `stableId`, folding attempts from different blobs; shard index
   in blob headers and file names; JS reporters in `merge-reports`.
5. Exit codes that separate test failure, interruption and infrastructure
   failure.
6. Proxy credentials answered on every backend, `use.proxy` per context and
   in `test.use`, a proxy option on the request client that context-bound
   clients and `route.fetch` inherit.
7. `--connect` honoured by `test` and `bdd`, `connectOptions` headers on
   `ws://` CDP URLs, `ferridriver browser serve` exposing an authenticated
   CDP endpoint.
8. `ferridriver bundle` and `test --from-bundle`; a bytecode cache key
   independent of paths and mtimes.
9. A long-lived `test` mode that takes further assignments on stdin.

## Build order

Each step lands on `main` working, with tests, before the next starts.

1. **ferridriver for the grid**: changes 1 to 6 above.
2. **The execution core**: worker capabilities and slots per resource, job
   requirements, priority and deadline, offer and acknowledge, heartbeat
   leases with pushed cancellation, the `attempt` and `delivery` split, job
   tokens, presigned streaming artifact upload. Monitors keep working
   through it unchanged.
3. **Suites**: content-addressed blobs and manifests, `suite_runs`,
   `suite_units`, `tests` and `test_results`, listing and grouping, the
   suite executor, live event ingestion, `ferricheck run` with live output
   and JUnit/JSON/blob reports, the web app's suite pages. BDD and JS/TS
   specs ship together since they share the runner.
4. **Monitors on the shared model**: browser checks write `test_results`
   and run through the suite executor; flake and duration history become
   one implementation.
5. **Sessions**: the recording relay generalized into the session router;
   agent sessions with CDP and MCP endpoints, live view and takeover;
   remote browsers for CI through `connectUrl`.
6. **Tunnels**: tunnel mode in the agent binary, the stream relay through
   the session map, per-job proxies on workers, allowlists, ephemeral
   tunnels from `ferricheck run --tunnel`.
7. **Operating pools**: sandbox isolation for public workers, egress proxy,
   queue-depth autoscaling signals, OIDC for CI, metering.
