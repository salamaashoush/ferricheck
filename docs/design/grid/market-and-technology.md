# Automation grid: market and technology research (2026-10-22)

ferricheck is heading towards an automation cloud built on ferridriver. In
that cloud, CI pipelines run whole JS/TS and Cucumber suites on remote workers,
sharded and parallel. AI agents get remote browser sessions. Synthetic checks
keep running. Customers attach their own machines or use vendor workers, and
tunnels let vendor workers reach apps on a laptop or in a private network.
This report studies how existing systems solve each of those problems. It
draws on official docs, engineering blogs and, where the docs were thin,
source code.

It deliberately leaves out ground already covered elsewhere:

- `../platform/` covers monitoring vendors, authoring, live view, Browserbase
  contexts, agent MCP, enterprise identity and private-location agents
  (Checkly, Datadog).
- `current-execution-model.md` describes ferricheck's jobs, leases and runner
  protocol.
- `ferridriver-capabilities.md` describes ferridriver's runner, sharding, blob
  reports, sessions and proxy hooks.

Claims about vendors carry their source URL. Where a fact rests on a
third-party mirror or a search snippet, or could not be confirmed, the text
says so.

## What the research says, in short

- **The market splits into two execution models, and the product needs
  both.**
  - In the remote-browser model, the test runner stays on the CI machine and
    only browser protocol crosses the network. Selenium Grid, Moon,
    BrowserStack's Playwright endpoint, Azure's Playwright Workspaces and
    every agent browser API work this way.
  - In the shipped-runner model, the suite is uploaded and runs beside the
    browser. saucectl and HyperExecute work this way.
  - The remote model needs no code shipping, but every command pays a round
    trip and the client CPU becomes the ceiling. The shipped model is faster
    and needs a bundle, dependencies and a cache. Agents need the first. CI
    suites are best served by the second. Monitoring already uses the second.
- **Work is pulled, never pushed.** Buildkite, GitHub Actions, GitLab,
  Testkube and every tunnel agent connect outbound and long-poll. Assignment
  takes two steps (offer, then acknowledge), and a lost worker is detected by
  a missing heartbeat. ferricheck's claim, lease and `SKIP LOCKED` design is
  already in this family.
- **Dynamic queues beat static shards for suites.** Playwright's `--shard`
  balances by test count. ferridriver's `--shard` uses a hash modulo. Cypress
  Cloud, Currents, Knapsack Pro and Buildkite's Test Engine pool instead hand
  out files or tests on demand, slowest first, from duration history. The
  most complete of these designs is the Test Engine pool: cost-budgeted
  leases with heartbeats, prefetch and release on SIGTERM.
- **Flake has converged on one definition.** A test is flaky if it fails then
  passes within a run, or passes and fails on the same commit. Quarantined
  tests still run. ferricheck's monitoring `flaky` status already uses the
  first half of this definition.
- **Tunnels share one shape.**
  - An outbound agent opens a few long-lived connections and multiplexes
    streams over them (HTTP/2 for Sauce Connect 5, QUIC for cloudflared,
    muxado for ngrok, WebSocket for BrowserStack).
  - The browser's traffic reaches the tunnel through a proxy setting, not
    through DNS tricks.
  - Several agents sharing one name give high availability.
  - Scope is enforced at the agent as well as at the server.
  - Playwright's `exposeNetwork` needs no separate daemon: it carries SOCKS
    streams back over the test's own WebSocket.
- **Untrusted code gets a VM boundary.** E2B, Vercel Sandbox, Fly, Lambda and
  GitHub-hosted runners all give each job or sandbox its own microVM or VM.
  Modal uses gVisor. Inside the boundary, Playwright's default (one browser
  per worker, one context per test) is the norm. No vendor defends sharing a
  browser across tenants.
- **Pricing follows the scarce resource**: parallel sessions, test minutes,
  recorded results or browser-hours. Self-hosted capacity is either free
  (GitHub) or charged per agent (Buildkite at $3.50, Testkube at $700 per
  month).

## Remote browser grids

### Selenium Grid 4

Grid 4 split the old hub into roles that can run in one process or apart
(https://www.selenium.dev/documentation/grid/components/):

- A **Router**, which holds no session state.
- A **Distributor**, which places sessions.
- A **Session Map** from session id to Node URI.
- A FIFO **New Session Queue**.
- An **Event Bus**, ZeroMQ-style publish and subscribe on ports 4442/4443
  (https://www.selenium.dev/documentation/grid/configuration/cli_options/).
- **Nodes**, which own slots.

**New session flow.**
- The Router enqueues the request and blocks.
- The Distributor polls the queue for the first request it can match and
  tries to reserve a slot.
- If every slot is busy, the request goes back in the queue. After
  `--session-request-timeout` (300 s by default) it is rejected.
- On success, the Distributor writes the Session Map. Later commands for that
  session go from the Router straight to the Node.

**Fast failure.** `--reject-unsupported-caps` fails a request at once when no
stereotype could ever match. The docs recommend it for grids that do not
scale on demand.

**Node registration and liveness.**
- A Node publishes a registration event on the bus, and the Distributor calls
  it back over HTTP to verify it.
- Heartbeats run every 60 s.
- The Distributor also health-checks every 120 s and purges dead nodes every
  30 s.
- A shared `--registration-secret` gates joining.
- A node is UP, DRAINING or UNAVAILABLE
  (https://www.selenium.dev/documentation/grid/advanced_features/graphql_support/).

**Slot matching.**
- Each slot carries a JSON stereotype. `DefaultSlotMatcher` decides whether a
  node can serve a request, and `DefaultSlotSelector` picks the slot. Both
  are swappable classes
  (https://www.selenium.dev/documentation/grid/configuration/toml_options/).
- `--drain-after-session-count` makes one-shot nodes.

**Dynamic Grid.**
- It maps images to stereotypes and starts one container per session, with a
  video sidecar per browser container. The sidecar writes files and uploads
  them with rclone (https://github.com/SeleniumHQ/docker-selenium/blob/trunk/README.md).
- On Kubernetes, KEDA's `selenium-grid` scaler reads the queue from
  `/graphql`. It scales only the node types whose stereotype matches queued
  requests.
- The default is a ScaledJob whose pods drain after one session. An HPA
  deployment needs a long termination grace and a preStop drain hook,
  because the HPA kills pods at random
  (https://github.com/SeleniumHQ/docker-selenium/blob/trunk/charts/selenium-grid/README.md).

**Relay.** A relay node forwards matching sessions to another WebDriver
endpoint: Appium, or a cloud such as Sauce
(https://docs.saucelabs.com/web-apps/automated-testing/selenium/selenium-grid/).
That gives a hybrid grid: local capacity first, the cloud as overflow.

**Observability.**
- Every request is traced with OpenTelemetry, with trace ids in the event
  logs
  (https://www.selenium.dev/documentation/grid/advanced_features/observability/).
- GraphQL exposes slot counts, queue size and sessions.

### Aerokube Moon and Selenoid

**Moon** (https://aerokube.com/moon/latest/)
- **Isolation.** One pod per session. A `defender` container in the pod
  allows exactly one session and enforces timeouts. The pod adds a recorder,
  proxy, X server and VNC only when a session asks for them.
- **State.** The Moon service keeps no session state, so replicas can span
  datacentres.
- **Protocols.** WebDriver (with BiDi), Playwright at
  `/playwright/<browser>/playwright-<version>`, CDP for Puppeteer, and
  Cypress.
- **Capacity.** Above cluster capacity, pods sit `Pending` until the 30-minute
  attempt timeout.
- **Artifacts.** Video, logs and HAR go to S3. Without S3 there is no video.
- **Tenancy and licensing.** Tenants are "quota" custom resources, each with
  its own namespace. The licence is $5 per parallel session per month, and 4
  sessions are free.

**Selenoid** was archived on 2024-12-17 (https://github.com/aerokube/selenoid).
Its model was simple and is still instructive:
- One Docker container per session.
- A blocking queue over `-limit`.
- An idle timeout and a hard maximum per session.
- Per-session logs, video from an ffmpeg sidecar, and VNC over a WebSocket.

### Azure Playwright Workspaces (formerly Microsoft Playwright Testing)

Microsoft Playwright Testing retired on 2026-03-08 and became Playwright
Workspaces in Azure App Testing. The retirement notice was read through a
third-party mirror of the Azure message,
https://mc.merill.net/message/AZ499860.

**Model.**
- "Playwright executes tests on the client machine ... and remotely controls
  cloud-hosted browsers. The test code remains on the client machine"
  (https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/overview-run-playwright-tests-at-scale).
- Results and traces land on the client.
- Wiring: a generated `playwright.service.config.ts`, a regional
  `PLAYWRIGHT_SERVICE_URL`, and Entra ID auth. Run with `--workers=20` or
  more
  (https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/quickstart-run-end-to-end-tests).
- Agents get CDP access and a remote MCP server.

**Limits.**
- 100 parallel workers per workspace. The quickstart says 50, so the docs
  disagree.
- What happens beyond the limit is not documented
  (https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/resource-limits-quotas-capacity).
- Microsoft itself points out that the client CPU becomes the bottleneck and
  suggests sharding on top
  (https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/concept-determine-optimal-configuration).

**Local apps.** The answer is Playwright's own `exposeNetwork: '<loopback>'`,
with no tunnel daemon
(https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/how-to-test-local-applications).
The tunnels section below describes how it works.

**Reporting and pricing.**
- A reporter uploads the HTML report to the customer's own storage account
  (https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/quickstart-advanced-diagnostic-with-playwright-workspaces-reporting).
- Billing is per test minute in cloud browsers, metered by the second
  (https://azure.microsoft.com/en-us/pricing/details/app-testing/). The page
  rendered no rates.

### BrowserStack

**Automate for Playwright**
(https://www.browserstack.com/docs/automate/playwright/playwright-capabilities)
- Endpoint: `wss://cdp.browserstack.com/playwright?caps=...`.
- Capabilities pin the server's Playwright version and declare the client's.
  Others select a tunnel and turn video, console and network logs on or off.

**The SDK** wraps the existing command: `npx browserstack-node-sdk <test
command>`, configured by a `browserstack.yml` with platforms and
`parallelsPerPlatform`
(https://www.browserstack.com/docs/automate/playwright/getting-started/nodejs/integrate-your-tests).
How it patches the runner internally is not documented.

**Queueing** (https://browserstack.com/docs/automate/selenium/queue-tests)
- On by default.
- Queue length is 5 for accounts with 1 to 5 parallels, otherwise equal to
  the parallel count.
- A queued test is dropped after 15 minutes.

**Automate TurboScale**, now "Automate Self-Hosted", runs the grid in the
customer's own AWS, Azure or GCP account. It installs by Helm chart on an
existing cluster, or by a CLI that builds everything on AWS
(https://www.browserstack.com/docs/automate-turboscale/getting-started/create-grid-with-helm).
The split between control plane and data plane is not public.

**Test Reporting and Analytics**, formerly Test Observability, has two parts
relevant here:
- **Failure classification.** It learns from manual triage tags (product bug,
  automation bug, environment issue) and needs tagged history
  (https://www.browserstack.com/docs/test-reporting-and-analytics/features/auto-failure-analysis).
- **Smart tags** (https://www.browserstack.com/docs/test-reporting-and-analytics/features/smart-tags):
  - Flaky: a pass on retry, or more than 50% status flips over the last 10
    runs.
  - New Failure and Always Failing.
  - Performance Anomaly: slower than the p95 of the last 100 runs.

### Sauce Labs

**saucectl ships the runner.**
- It uploads a payload to app storage. A Sauce VM fetches it and runs the
  tests (https://docs.saucelabs.com/dev/cli/saucectl/architecture/).
- `rootDir` bounds what is shipped, and `.sauceignore` excludes paths.
- Dependencies, two mutually exclusive ways
  (https://docs.saucelabs.com/web-apps/automated-testing/playwright/yaml/):
  - `npm.packages`: installed on the VM.
  - `npm.dependencies`: bundled from local `node_modules`.
  - Either way, `registries` and `usePackageLock` are supported.
- Parallelism and retries:
  - `concurrency` caps suites in flight, and the client queues the rest.
  - A suite can set `shard: spec` (one job per spec) or `shard:
    concurrency`.
  - `retries` with `passThreshold`.
- Docker mode was removed in v0.138.0 in 2023
  (https://github.com/saucelabs/saucectl/releases/tag/v0.138.0). Only the
  cloud mode remains.

**Insights.** It flags "Flaky Results", and it trains a failure-pattern model
per organization after 3 or more failures of tests with the same name. That
model covers Selenium and Appium only
(https://docs.saucelabs.com/insights/failure-analysis/).

### Session APIs for agents

The platform report already covers Browserbase contexts and live view. What
matters here is lifecycle, capacity and pricing.

**Browserbase**
- **Create.** `POST /v1/sessions` takes `timeout` (60 to 21600 s),
  `keepAlive`, region, proxies, context, `allowedDomains` and recording
  options. It returns a CDP `connectUrl`
  (https://docs.browserbase.com/reference/api/create-a-session).
- **End.** A session ends on timeout, on `close`, on disconnect (unless kept
  alive), or after 10 minutes without CDP commands. A kept-alive session has
  to be released explicitly or it bills until timeout
  (https://docs.browserbase.com/guides/long-running-sessions).
- **Over the limit.** The answer is `429` with `x-ratelimit-*` and
  `retry-after` headers. The request is not queued
  (https://docs.browserbase.com/guides/concurrency-rate-limits).

**Steel** (https://docs.steel.dev/overview/sessions-api/session-lifecycle)
- Default lifetime is 5 minutes, up to 24 hours by plan.
- `inactivityTimeout` counts CDP and input activity.
- A client can reserve a session UUID before creating the session.
- `steel-browser` is Apache-2.0 and self-hosts as one container
  (https://github.com/steel-dev/steel-browser).

**Hyperbrowser** (https://hyperbrowser.ai/docs/sessions/overview) and
**Anchor** (https://docs.anchorbrowser.io/introduction) follow the same
shape: create, get a CDP WebSocket, release, with stealth and proxies as
paid extras.

**Browser Use Cloud** (https://docs.browser-use.com/cloud/introduction)
separates raw browsers (`POST /api/v4/browsers`) from agent runs. It states
that "Disconnecting CDP does not stop the managed browser".

**Cloudflare Browser Run (formerly Browser Rendering)**
- External CDP: acquire a browser at
  `.../browser-run/devtools/browser` and reattach by session id. A
  `keep_alive` of up to 20 minutes is set only at acquisition
  (https://developers.cloudflare.com/browser-rendering/cdp/).
- Reuse: `disconnect()` leaves the browser running for other clients, while
  `close()` kills it for everyone. They recommend one context per request
  (https://developers.cloudflare.com/browser-rendering/workers-bindings/reuse-sessions/).
- Limits: 200 concurrent browsers and 3 new per second on paid plans
  (https://developers.cloudflare.com/browser-rendering/limits/).

**Patterns across these APIs.**
- Every one separates the session (a billable resource with an id) from the
  connection to it (a CDP WebSocket that can drop and reattach).
- Every one needs an explicit release, an idle timeout and a hard timeout.
- None queues when full: they answer 429. Test grids queue instead
  (Selenium for 300 s, BrowserStack for 15 minutes).

## Two execution models

Remote browser:
- The client keeps its runner. Its fixtures, `globalSetup` and filesystem
  work unchanged, and nothing is shipped.
- Every Playwright call becomes a round trip. Results are assembled on the
  client.
- Azure, BrowserStack's endpoint, Moon, Selenium and every agent API use it.
- It is the only model that fits an agent, whose "test code" is a sequence of
  tool calls decided live.

Shipped runner:
- The suite and its dependencies are packaged and run on a machine beside the
  browser.
- HyperExecute's own pitch states the trade-off: a grid "routes every command
  through a hub to a remote node", whereas they run "your test script and
  browser on one machine", claiming "up to 70% faster" without a published
  method (https://www.testmuai.com/hyperexecute/).
- saucectl works this way too.
- It costs a bundle format, dependency installation, caching and a
  reproducibility story.
- A ferricheck browser check is already a shipped runner: the script travels
  in the job, and ferridriver runs it on the runner.

Hybrids exist:
- Cypress Cloud and Currents keep the runner in the customer's CI and
  coordinate only the order of work.
- Testkube runs both runner and browser in the customer's cluster and keeps
  only the control plane hosted.

## Test distribution

### Playwright sharding and report merge

**How `--shard` splits tests.** Read from source in
`packages/playwright/src/runner/testGroups.ts`
(https://github.com/microsoft/playwright/blob/main/packages/playwright/src/runner/testGroups.ts):
- Tests are grouped first. A group never spans a project, a worker-fixture
  hash or a file.
- A non-parallel file is one group. In parallel mode, each test is its own
  group, except serial suites and files with `beforeAll`/`afterAll` hooks,
  which are chunked.
- `filterForShard` gives each shard `floor(total / shards)` tests, by count.
  It walks groups in order and assigns each to the shard whose range holds
  its first test.
- Duration is never used. An internal `PWTEST_SHARD_WEIGHTS` environment
  variable exists but is undocumented.
- The docs confirm that without `fullyParallel`, whole files are assigned and
  uneven files give uneven shards
  (https://playwright.dev/docs/test-sharding).

**Merging.**
- Each shard writes a blob report (results plus attachments), and
  `merge-reports` combines them into any reporter's output.
- The documented CI setup is a shard matrix with `fail-fast: false`, blobs
  uploaded `if: !cancelled()`, and a merge job
  (https://playwright.dev/docs/test-sharding).
- `TestConfig.tag` labels blobs from different environments.

**Outcomes and retries** (https://playwright.dev/docs/test-retries)
- Outcomes are passed, flaky (failed, then passed on a retry) and failed.
- After a failure, the worker process and its browser are discarded, so the
  retry runs in a fresh worker.
- `TestCase.id` is a stable key from file, title and project
  (https://playwright.dev/docs/api/class-testcase).

**Other flags** (https://playwright.dev/docs/test-cli)
- `--last-failed`, `--only-changed` (which follows imports),
  `--fail-on-flaky-tests`, `--max-failures`, `--repeat-each` (the burn-in
  primitive) and `--test-list`.
- Version 1.63 added test locks: tests naming the same lock never run
  concurrently (https://playwright.dev/docs/test-parallel#test-locks). This
  is coordinated inside one runner process. Whether it spans shards was not
  confirmed, and inference says it cannot.

ferridriver mirrors most of this surface. Its `--shard` is a hash modulo per
test that splits serial groups, and `merge-reports` does not reconcile
duplicate attempts of one test (`ferridriver-capabilities.md`).

### Coordinators: Cypress Cloud, Currents, Sorry-Cypress

**Cypress Cloud** (https://docs.cypress.io/cloud/features/smart-orchestration/parallelization)
- Every CI machine runs `cypress run --record --parallel`. Machines
  register, and each pulls one spec at a time.
- `--ci-build-id` ties machines into one run, and is derived from CI
  variables when absent.
- The run closes 60 s after the last machine, so late groups can join.
- Specs are handed out longest first, from per-browser duration history
  (https://docs.cypress.io/cloud/features/smart-orchestration/load-balancing).
- Specs that failed in the previous run go first, on paid tiers only
  (https://docs.cypress.io/cloud/features/smart-orchestration/spec-prioritization).
- Auto-cancellation stops handing out specs after N failures, lets specs in
  flight finish, and never counts flaky tests
  (https://docs.cypress.io/cloud/features/smart-orchestration/run-cancellation).
- Rerun optimization reruns only failed, skipped, new or modified tests
  against an anchor run
  (https://docs.cypress.io/cloud/features/smart-orchestration/rerun-optimization).

**Currents** (https://docs.currents.dev/guides/ci-optimization/playwright-orchestration)
- **Handout.** "Orchestration dynamically pulls test files from a central
  server, and each pull starts a fresh Playwright process."
  - Files are packed heaviest first into a batch of lanes.
  - Granularity is the file.
  - The orchestrator does not know about machines: a machine that joins after
    the queue is claimed gets nothing.
- **Limitations they document.**
  - Project dependencies are unsupported.
  - `globalSetup` runs once per pull.
  - Reports arrive fragmented and need blob plus `merge-reports`.
- **Run identity** (https://docs.currents.dev/guides/parallelization-guide/ci-build-id).
  The CI build id includes the run attempt, because a completed run accepts
  no new results.
- **Fail-fast** (https://docs.currents.dev/guides/ci-optimization/fail-fast-strategy).
  `--pwc-cancel-after-failures` aborts across all machines, and only failed
  tests count. `currents cancel` runs in a GitHub `if: cancelled()` step.
- **Machine loss**
  (https://docs.currents.dev/guides/ci-optimization/ci-tests-on-spot-instances).
  On a configured signal, the client asks the server to reassign its tests.
  Nothing describes a heartbeat reclaim.
- **Actions** (https://docs.currents.dev/guides/currents-actions/reference/actions).
  Rules can skip a test, quarantine it (it runs and is reported skipped), or
  tag it. A fixture applies them before and after each test.

**Sorry-Cypress** is the open-source director that emulates the Cypress
recording API. Read from source at https://github.com/sorry-cypress/sorry-cypress:
- **Routes.** `POST /runs`, `POST /runs/:id/instances` (next spec), and
  result and artifact routes.
- **Run identity.** The run id is `md5(ciBuildId + projectId)`. The first
  machine creates the run, and later ones hit a duplicate key and join it.
- **Claiming.** An atomic Mongo `updateOne` on the first unclaimed spec, in
  the order the client sent. There is no duration balancing.
- **Inactivity.** A run is marked timed out after 180 s without activity.
- **Crash recovery.** A spec claimed by a crashed machine is never reclaimed,
  except through a GitLab job-retry option.
- **Vendor lock-in.** Cypress 13 began blocking third-party recording
  services (https://www.cypress.io/blog/defense-intellectual-property), and
  Currents suspended its Cypress integration for 13 and later
  (https://docs.currents.dev/resources/reporters/cypress-cloud). An
  orchestration layer that depends on another vendor's private API can be
  shut off.

### Knapsack Pro and Buildkite Test Engine

**Knapsack Pro.**
- Two modes:
  - Queue mode (now called "Normal Mode"): each node fetches a batch from the
    top of a queue sorted slowest first, runs it, reports timings and asks
    again (https://docs.knapsackpro.com/overview/).
  - Regular mode: a deterministic split by timing.
- The API avoids every node uploading the file list. Each node first tries
  to connect to an existing queue, and sends the list only on
  `ATTEMPT_CONNECT_TO_QUEUE_FAILED` (https://docs.knapsackpro.com/api/v1/).
  `fixed_queue_split` replays a split on reruns.
- If the API is unreachable, nodes fall back to splitting by file name.
  Fallback is disabled for retried nodes, so a retry cannot take a different
  split (https://docs.knapsackpro.com/ruby/reference/).
- RSpec files slower than 70% of the per-node target are split by example
  (https://docs.knapsackpro.com/ruby/split-by-test-examples/).
- A retried node reruns only what failed on it
  (https://docs.knapsackpro.com/ruby/retry-only-failures/).

**Buildkite Test Engine pool** has the most complete lease design found.
Source: https://github.com/buildkite/test-engine-client/blob/main/docs/pool-exec.md.
- **Leases.** Workers lease work from a pool keyed by the CI step. A lease is
  sized by cost (`--pool-lease-cost duration_p90_ms=120000`), not by count.
- **Liveness.** Leases are heartbeated. On SIGINT or SIGTERM a worker
  releases its lease, so others need not wait for it to expire.
- **Prefetch.** The next lease is requested just before the current one
  should finish. The estimate uses p50/p90 history adjusted by this worker's
  measured speed.
- **Runner process.** `pool exec` keeps one persistent runner process, so
  startup is paid once. `pool consume` spawns one per lease
  (https://github.com/buildkite/test-engine-client/blob/main/docs/pool-consume.md).
- **Retries.** Local retries create no new scheduler attempts. A retried CI
  job that finds the pool consumed exits 1 if there were failures, so a retry
  cannot hide them.
- **Fallback.** When the scheduler fails, work falls back to alphabetical
  round-robin. A mid-run fallback may run a test twice but never skips one.
- **Planning.** `pool plan --target-time 2m` recommends a worker count.

### HyperExecute

HyperExecute (LambdaTest, now TestMu AI) is driven by YAML
(https://www.testmuai.com/support/docs/deep-dive-into-hyperexecute-yaml/):
- **Splitting.**
  - `autosplit` with `concurrency` VMs.
  - `testDiscovery` is a command printing one item per line, run locally or
    remotely, and `testRunnerCommand` runs one item via `$test`. That makes
    the split granularity whatever discovery prints: files, scenarios or
    tags.
  - Matrix and hybrid modes.
  - `dynamicAllocation` distributes at runtime.
- **Retries and fail-fast.**
  - `retryOnFailure` with `maxRetries` of 1 to 5, and `errorRegexps` to retry
    only some errors.
  - `failFast.maxNumberOfTests` counts consecutive failures.
- **Caching and services.**
  - `cacheKey: '{{ checksum "pom.xml" }}'` with `cacheDirectories`.
  - `pre`/`post` steps.
  - `background` services and `tunnel: true`.
- **Artifacts and priority.** `uploadArtefacts` and job priority labels.

Code arrives as a zip the CLI uploads. A selective `--target-path` exists for
monorepos, `differentialUpload` sends only changed files, and `sourcePayload`
pulls from git instead
(https://www.lambdatest.com/support/docs/hyperexecute-cli-run-tests-on-hyperexecute-grid/).
Flaky defaults are the last 10 runs at a 20% threshold, and five consecutive
failures auto-mute a test.

### Testkube

**Architecture** (https://docs.testkube.io/articles/architecture)
- The control plane holds the API, Postgres, NATS and object storage.
- Only the control plane's API holds storage keys. Everything else gets
  presigned URLs.

**Agents.** "All network traffic is initiated from the Agent to the Control
Plane", over a bidirectional gRPC stream on 443 that needs HTTP/2 through
proxies (https://docs.testkube.io/articles/install/overview).

**TestWorkflow CRD** (https://docs.testkube.io/articles/test-workflows)
- Declares content (git or inline files), a container and steps.
- `parallel` runs each worker in its own pod
  (https://docs.testkube.io/articles/test-workflows-parallel):
  - `count`/`maxCount` and `shards` over a glob.
  - `matrix`.
  - `transfer` copies files into workers, and `fetch` copies them back.
  - Its Playwright example is static: `--shard {{ index + 1 }}/{{ count }}`.

**Triggers and scheduling**
- Triggers watch any Kubernetes resource event
  (https://docs.testkube.io/articles/test-triggers).
- Cron is scheduled centrally. An `OnlyWhenMatches` policy queues executions
  for offline runners (https://docs.testkube.io/articles/scheduling-tests).

**Pricing.** $700 a month per connected runner agent
(https://testkube.io/pricing).

### Cucumber

**cucumber-js parallel** (read from source,
https://github.com/cucumber/cucumber-js/blob/main/src/runtime/parallel/test_cases_phase.ts)
- Version 13 moved the parallel runtime to worker threads.
- A coordinator hands each idle worker the first queued pickle (scenario)
  that `parallelCanAssign` allows.
  - The helper `atMostOnePicklePerTag` keeps conflicting scenarios apart.
  - If nothing is assignable and nothing is running, the coordinator forces
    the head and warns.
- A worker that dies fails the whole run. Nothing is reassigned
  (https://github.com/cucumber/cucumber-js/blob/main/src/runtime/parallel/adapter.ts).

**Sharding, retries and reruns**
- `--shard i/n` takes scenarios round-robin by index, with no timing
  (https://github.com/cucumber/cucumber-js/blob/main/docs/sharding.md).
- `--retry N` with `--retry-tag-filter` gives each attempt a fresh World
  (https://github.com/cucumber/cucumber-js/blob/main/docs/retry.md).
- The rerun formatter writes `file:line` entries.

**Messages.** The NDJSON message protocol is the natural merge format
(https://github.com/cucumber/messages/blob/main/jsonschema/messages.md):
- `TestCaseStarted.attempt` numbers attempts.
- `workerId` "could be an index, uuid, machine name".
- `TestCaseFinished.willBeRetried` marks attempts that will be retried.
- No official tool merges NDJSON from several machines.

**Cucumber-JVM**
(https://github.com/cucumber/cucumber-jvm/blob/main/cucumber-junit-platform-engine/README.md)
- Distributes by scenario by default.
- Declares exclusive resources by tag, the same idea as Playwright locks.

**Across machines.** The examples found split by scenario through a
discovery command (HyperExecute), or support Cucumber directly
(https://github.com/buildkite/test-engine-client/blob/main/docs/cucumber.md).

### Flake classification and quarantine

**Buildkite Test Engine.** Flaky means passed and failed on the same commit
SHA.
- Monitors (https://buildkite.com/docs/test-engine/workflows/monitors):
  - pass-on-retry, which recovers after 7 days or 100 executions;
  - transition count;
  - a probabilistic score.
- Muting is preferred to skipping because a muted test keeps producing data
  (https://buildkite.com/docs/pipelines/configure/tests/test-suites/test-state-and-quarantine.md).

**Trunk.**
- It detects pass-on-retry on the same commit on any branch, failure rate per
  branch scope, and failure counts (https://docs.trunk.io/flaky-tests/detection).
- Quarantined tests still run. The CLI rewrites the exit code to 0 when every
  failure is quarantined, and fails safe if the service is down
  (https://docs.trunk.io/flaky-tests/quarantining).

**Datadog.**
- Early Flake Detection fetches the known-test list, retries each new test up
  to 10 times, and marks it flaky on any failure
  (https://docs.datadoghq.com/tests/flaky_test_management/early_flake_detection/).
- Auto Test Retries are capped at 5 per test and 1000 per session
  (https://docs.datadoghq.com/tests/flaky_test_management/auto_test_retries/).
- Test Impact Analysis skips a test whose covered files are unchanged since
  it last passed
  (https://docs.datadoghq.com/tests/test_impact_analysis/how_it_works/).

**Cypress Cloud** grades flake rate as low (up to 10%), medium (up to 50%)
and high, and can block merges with a commit status
(https://docs.cypress.io/cloud/features/flaky-test-management).

**Patterns across the products.**
- Retries happen on the same machine (a fresh worker for Playwright, local
  retries for the Test Engine pool).
- Work moves to another machine only when the first one is lost.
- Cancellation always means "stop handing out work, let in-flight units
  finish".

## Pull-based agents

### Buildkite

**Tokens** (https://buildkite.com/docs/agent/v3/tokens)
- A long-lived **agent token** registers an agent.
- Registration returns a **session token** for the life of the connection.
- Accepting a job mints a **job token** that dies with the job.

**API.** The Go source shows `ping`, then `acquire`, `accept`, `start` and
`finish` on `jobs/{id}`, and log upload in chunks
(`POST jobs/{id}/chunks?sequence=&offset=&size=`). The ping response can
carry an assigned job and an action
(https://github.com/buildkite/agent/blob/main/api/jobs.go,
https://github.com/buildkite/agent/blob/main/api/pings.go,
https://github.com/buildkite/agent/blob/main/api/chunks.go).

**Job states.** `scheduled`, then `assigned`, then `accepted`, then
`running`, then `finished`, plus `expired` when no agent took a scheduled job
in time (https://buildkite.com/docs/pipelines/configure/defining-steps).

**Targeting.** Jobs target a queue inside a cluster, plus agent tags
(https://buildkite.com/docs/pipelines/clusters/manage-queues).

**One-shot agents** (https://buildkite.com/docs/agent/v3/configuration)
- `disconnect-after-job` runs exactly one job.
- `acquire-job` binds an agent to one named job. That is how the Kubernetes
  stack ties a pod to its job: one Kubernetes Job per Buildkite job
  (https://github.com/buildkite/agent-stack-k8s).

**Autoscaling.** The scaler polls the metrics API (`ScheduledJobsCount`,
`IdleAgentsCount` and others) every 10 seconds and sets the ASG's desired
count. Scale-in happens by agents disconnecting when idle
(https://github.com/buildkite/buildkite-agent-scaler).

**Signed pipelines**
(https://buildkite.com/docs/agent/self-hosted/security/signed-pipelines)
- Steps are signed as JWS. The signature covers commands, env, plugins and
  the repository URL, so a step cannot be replayed in another repository.
- Agents that run jobs hold only the public key.

**Secrets.** Secrets are scoped to a cluster and released by access policies
over claims such as `pipeline_id` and `cluster_queue_id`
(https://buildkite.com/docs/pipelines/security/secrets/buildkite-secrets/access-policies).

**Cancellation and lost agents** (https://buildkite.com/docs/agent/lifecycle)
- Cancellation sends SIGTERM, waits 10 s, then SIGKILL. A further 5 s is
  allowed to upload the log.
- An agent silent for 3 minutes is marked lost, and its job can be
  reassigned after about 4 minutes
  (https://buildkite.com/releases/2024-q1/faster-reassignment-for-lost-agents).

**Hosted agents** are destroyed after each job and isolated at the
hypervisor. They keep NVMe cache volumes and git mirrors per cluster
(https://buildkite.com/docs/pipelines/hosted-agents).

**Pricing.** Self-hosted agents cost $3.50 a month each after 10 included
(https://buildkite.com/pricing).

### GitHub Actions self-hosted runners

**Protocol**
(https://github.com/actions/runner/blob/main/src/Sdk/WebApi/WebApi/BrokerHttpClient.cs)
- The runner creates a session, long-polls `GET message`, and acknowledges a
  job with `POST acknowledge`.
- Registration is a one-hour token used once at config time
  (https://github.com/actions/runner/blob/main/docs/design/auth.md):
  - The runner generates an RSA key pair and registers the public key.
  - It then authenticates with tokens it signs itself.
  - Job messages are encrypted to its public key and carry a job-scoped token.

**Assignment** (https://docs.github.com/en/actions/reference/runners/self-hosted-runners)
- By `runs-on` labels and runner groups.
- A job not picked up within 60 s is re-queued. One still queued after 24
  hours fails.

**JIT runners.** `generate-jitconfig` returns a single-use configuration for
a runner that runs one job and is removed
(https://docs.github.com/en/rest/actions/self-hosted-runners).

**ARC runner scale sets**
(https://docs.github.com/en/actions/concepts/runners/actions-runner-controller)
- A listener pod holds the long poll. On "Job Available" it checks capacity,
  acknowledges, and raises the replica count.
- Each ephemeral runner registers with a JIT config and is deleted after its
  job.
- `minRunners` is a warm idle pool, and the default scales to zero.

**Cancellation**
(https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation)
- SIGINT, then SIGTERM after 7.5 s, then a kill 2.5 s later.
- After 5 minutes the server terminates anything still running.

**Security.** Self-hosted runners "should almost never be used for public
repositories" because they "can be persistently compromised by untrusted
code" (https://docs.github.com/en/actions/reference/security/secure-use).

**Pricing.** A $0.002/minute platform fee for self-hosted runners was
announced for March 2026, then postponed
(https://github.blog/changelog/2025-12-16-coming-soon-simpler-pricing-and-a-better-experience-for-github-actions/).
No new date was found.

### GitLab runners

**Polling** (https://docs.gitlab.com/ci/runners/long_polling/)
- Runners poll `POST /api/v4/jobs/request`.
- Workhorse parks the request on a Redis key. Job creation bumps the key and
  releases the parked requests, the same idea as ferricheck's per-location
  `Notify`.

**Assignment.**
- Assignment rescues conflicts: competing runners get 409 and try the next
  job (https://docs.gitlab.com/development/cicd/).
- A newer two-phase commit, behind a feature flag, removes the job from the
  pending queue on assignment. It waits for the runner's acknowledgement plus
  keep-alives, and retries the job if no acknowledgement arrives
  (https://gitlab.com/gitlab-org/gitlab/-/merge_requests/204265).
- A known race lets two runners both believe they own a job
  (https://gitlab.com/gitlab-org/gitlab/-/issues/578881). Exactly-once
  without a lease and acknowledgement is hard even for GitLab.

**Tokens and tags.** Runner authentication tokens (`glrt-`) replace
registration tokens. Tags and other settings now live on the server, and a
runner must carry all of a job's tags
(https://docs.gitlab.com/ci/runners/new_creation_workflow/,
https://docs.gitlab.com/ci/runners/configure_runners/).

**Autoscaling.** Fleeting plugins drive cloud instance groups
(https://docs.gitlab.com/runner/executors/docker_autoscaler/):
- `capacity_per_instance` and `max_use_count`. Setting both to 1 gives one
  fresh instance per job.
- `idle_count`/`idle_time`, scheduled by cron `periods`.

**Cache.** `cache:key:files` derives the key from content and falls back
through ordered keys (https://docs.gitlab.com/ci/caching/).

### Exactly-once, heartbeats and cancellation compared

All three systems separate offering a job from the worker taking it:
- Buildkite: assigned, then accepted.
- GitHub: message, then acknowledge.
- GitLab: assignment, then the two-phase acknowledgement.

All three also bound the time a job can wait (expiry, 24 hours, 1 hour) and
detect a lost worker from silence (3 minutes, session expiry, keep-alive).
They escalate cancellation by signals, with a server-side backstop.

ferricheck's claim already doubles as a heartbeat that renews leases and
returns `cancelled` jobs (`current-execution-model.md`). What it lacks is
the acknowledgement step and signal escalation inside the runner.

## Shipping code to workers

### Bundles, checkouts and images

Four patterns appear:

- **Bundle upload.** saucectl zips `rootDir`. HyperExecute zips the project
  and can send only differences. A bundle is self-contained and reproducible,
  but `node_modules` is the hard part: both vendors offer "install on the
  worker" or "ship what you have".
- **Checkout on the worker.** Testkube's `content.git` mounts a revision with
  sparse paths and short-lived GitHub App tokens
  (https://docs.testkube.io/articles/test-workflows-content). This needs
  repository credentials on the worker.
- **The customer's CI does the checkout.** Cypress Cloud and Currents
  coordinate machines that already have the code. Nothing is shipped, but
  the customer pays for the machines.
- **Container image.** The Playwright image is pinned to a version
  (`mcr.microsoft.com/playwright:v1.64.0-noble`). It needs `--ipc=host` and
  `--init`, and it disables the Chromium sandbox when run as root
  (https://playwright.dev/docs/docker). Browsers are tied to a runner
  version, and unused ones are garbage-collected unless told otherwise
  (https://playwright.dev/docs/browsers).

ferridriver bundles every spec into one module with rolldown at run time and
cannot run `test` from a prebuilt bundle. Module resolution needs
`node_modules` on disk at bundle time, and the bytecode cache key includes
absolute paths and mtimes (`ferridriver-capabilities.md`). So today's shape
is "checkout plus install on the worker". A prebuilt-bundle mode would turn
it into the cheaper "upload one artifact".

### Content-addressed caching

Bazel's Remote Execution API is the reference design
(https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto):
- An action is a command digest plus an input-root digest, a Merkle tree of
  directories.
- `FindMissingBlobs` makes the client upload only what the server lacks, and
  the action cache maps an action digest to its result.
- `Platform` properties select a worker, and `timeout` excludes queue time.

Other systems apply the same idea in smaller ways:
- Turborepo's remote cache can sign artifacts with HMAC and treat a bad
  signature as a miss
  (https://turborepo.dev/docs/core-concepts/remote-caching).
- `actions/cache` matches exact keys, then prefix `restore-keys`, and never
  overwrites a key (https://github.com/actions/cache).
- BuildKit can export its cache to a registry, S3 or the GitHub cache
  (https://docs.docker.com/build/cache/backends/).

For a suite run, the inputs split into four layers:
- the test sources, which change every commit;
- the dependency tree, keyed by lockfile hash;
- the browsers, keyed by ferridriver version;
- the base image, pinned by digest.

Each layer wants its own cache.

### Secrets

**OIDC replaces long-lived keys.**
- GitHub issues a per-job ID token (`iss` is
  `https://token.actions.githubusercontent.com`, `sub` like
  `repo:ORG/REPO:environment:NAME`), which a third party exchanges for a
  short-lived credential
  (https://docs.github.com/en/actions/reference/security/oidc).
- GitLab's `id_tokens` and Buildkite's `oidc request-token` do the same
  (https://docs.gitlab.com/ci/secrets/id_token_authentication/,
  https://buildkite.com/docs/pipelines/security/oidc).
- A CI job calling ferricheck should authenticate this way rather than with
  a stored API key.

**Redaction is best effort.**
- Buildkite skips values under 6 bytes
  (https://buildkite.com/docs/pipelines/configure/managing-log-output).
- GitLab requires 8 characters with no spaces (https://docs.gitlab.com/ci/variables/).
- GitHub warns that structured data defeats masking.

**Incidents show that secrets handed to untrusted code are exfiltrable by
design.**
- CircleCI's 2022 breach exfiltrated customer environment variables
  (https://circleci.com/blog/jan-4-2023-incident-report/).
- Codecov's modified uploader sent CI environments to an attacker
  (https://about.codecov.io/security-update/).
- Travis CI exposed upstream secrets to forked pull requests
  (https://www.theregister.com/2021/09/15/travis_ci_leak/).

Vercel Sandbox brokers credentials outside the sandbox instead of injecting
them (https://vercel.com/docs/vercel-sandbox/concepts).

## Tunnels

### Vendor tunnels

**BrowserStack Local**
(https://www.browserstack.com/docs/local-testing/network-and-architecture)
- **Connection.** The binary authenticates and is assigned a "repeater"
  inside BrowserStack. It dials the repeater on 443 with an SSL protocol
  carried over WebSockets, and falls back to a slower legacy protocol when
  WebSockets are blocked.
- **Direction.** The repeater never initiates connections. The remote
  browser sends its traffic through the repeater, which restricts which
  machines may use the tunnel.
- **Flags** (https://www.browserstack.com/docs/local-testing/binary-params):
  - `--local-identifier` names concurrent tunnels.
  - `--force-local` resolves nothing over the public internet.
  - `--include-hosts`/`--exclude-hosts` scope traffic, and exclude wins.
  - `--only` restricts the tunnel to listed host, port and TLS entries.
- **Conflicts.** A second binary without an identifier cuts off the first
  (https://browserstack.com/docs/automate/selenium/manage-multiple-connections).

**Sauce Connect 5**
(https://docs.saucelabs.com/secure-connections/sauce-connect-5/architecture/)
- **Architecture.** A controller, an "HTTP/2 connection manager" holding
  long-lived TLS HTTP/2 connections to Sauce Connect servers, and an embedded
  forward proxy. That proxy is Sauce's open-source Go Forwarder, which
  handles HTTP/1, HTTP/2, WebSocket, SSE, raw TCP and PAC
  (https://github.com/saucelabs/forwarder).
- **History.** Version 5 replaced the proprietary KGP protocol with HTTP/2.
  Version 5.2 allows 4 connections per core, up to 16, with 256 streams each
  (https://prod-marketing.saucelabs.com/resources/blog/sauce-connect-5-2-0-migration).
- **Flags** (https://docs.saucelabs.com/dev/cli/sauce-connect-5/run/):
  - `--tunnel-name` is required, and `--region` places the tunnel.
  - `--tunnel-domains` or `--direct-domains` route traffic, and
    `--deny-domains` blocks it.
  - `--tls-resign-domains` defaults to re-signing everything (MITM), and
    `--tls-passthrough-domains` exempts domains.
  - `--proxy-localhost` defaults to `deny`.
- **Pools.** N clients with one name plus `--tunnel-pool` share traffic
  round-robin. Without the flag, a second client kills the first. Pools are
  "not self-healing", and tests on a failed member may fail
  (https://docs.saucelabs.com/secure-connections/sauce-connect-5/guides/tunnel-pool/).
- **Sharing.** Tunnels are shared by role, and tests name a `tunnelOwner`
  (https://docs.saucelabs.com/secure-connections/sauce-connect-5/guides/sharing-tunnel/).

**LambdaTest tunnel** (https://www.lambdatest.com/support/docs/lambda-tunnel-modifiers/)
- `--mode ssh|tcp|ws`, with SSH over 22, 443 or a WebSocket.
- `--load-balanced`, `--allowHosts`, `--bypassHosts` and `--shared-tunnel`.
- Underpass is a desktop GUI for the same tunnel.

### Playwright `exposeNetwork`

This is the only design found that needs no separate tunnel process, and it
is worth copying. Read from source at
https://github.com/microsoft/playwright (`playwrightServer.ts`,
`localUtilsDispatcher.ts`, `socksProxy.ts`, `chromium.ts`):

- The client sends its rules in an `x-playwright-proxy` header on the
  connect WebSocket. Rules are host patterns, IPs or `<loopback>`
  (https://playwright.dev/docs/api/class-browsertype).
- The server starts a SOCKS5 proxy on `127.0.0.1:0` for that connection. It
  launches the browser with that proxy, and on Chromium adds
  `--proxy-bypass-list=<-loopback>` so loopback is not bypassed.
- Each matching SOCKS CONNECT becomes `socksRequested`/`socksData` events on
  the same Playwright WebSocket. The client checks the rule again, refuses
  misses with `ERULESET`, and opens the real TCP socket on its side.
  Non-matching hosts are dialled directly by the server.
- Browser reuse mode refuses a SOCKS proxy, so `exposeNetwork` costs one
  browser launch per connection.

ferridriver declares `exposeNetwork` in `ConnectOptions` but never reads it,
and it has no Playwright server protocol (`ferridriver-capabilities.md`).

### General-purpose tunnels

**ngrok.**
- The agent keeps one TLS session on 443, with heartbeats and reconnects
  (https://ngrok.com/docs/gateway/agent/how-it-works).
- The ngrok-rust source shows muxado typed streams carrying auth, bind and
  proxy RPCs (https://github.com/ngrok/ngrok-rust). Each inbound connection
  arrives as a stream opened by the server, with a header naming the client
  address and protocol.
- The muxado README admits head-of-line blocking on loss
  (https://github.com/inconshreveable/muxado).
- Traffic Policy acts on TCP connect, HTTP request and HTTP response, with
  actions such as `restrict-ips`, `oauth` and `jwt-validation`
  (https://ngrok.com/docs/traffic-policy/concepts/phases).
- The agent picks the lowest-latency of 8 PoPs by DNS
  (https://ngrok.com/docs/universal-gateway/points-of-presence).

**Cloudflare Tunnel.**
- **Connections.** cloudflared opens 4 outbound connections to at least 2
  datacentres
  (https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/configure-tunnels/tunnel-availability).
  Each replica adds 4, up to 25 replicas. Requests go to the nearest replica,
  with no load balancing (https://developers.cloudflare.com/tunnel/configuration).
- **Transport.** QUIC first, falling back to HTTP/2, on port 7844. The first
  QUIC stream carries Cap'n Proto registration RPC. Each data stream starts
  with a `ConnectRequest` naming destination and type (http, websocket or
  tcp), per the cloudflared source.
- **Why QUIC.** "TCP traffic sent over HTTP/2 is susceptible to Head of Line
  (HoL) blocking"
  (https://blog.cloudflare.com/getting-cloudflare-tunnels-to-connect-to-the-cloudflare-network-with-quic/).
- **Rules.** Ingress rules must end in a catch-all. Private-network routes
  accept CIDR and port allow/deny rules.

**Tailscale.**
- `tsnet` embeds a tailnet node in a Go program on gVisor's userspace TCP/IP
  stack (https://tailscale.com/kb/1244/tsnet). `Loopback()` starts a SOCKS5
  proxy onto the tailnet, which a browser's `--proxy-server` could point at
  directly.
- Auth keys can be ephemeral and tagged (https://tailscale.com/kb/1085/auth-keys).
- Direct paths succeed over 90% of the time, otherwise traffic falls back to
  DERP relays (https://tailscale.com/blog/how-nat-traversal-works). DERP is
  TCP and throttled for fairness
  (https://tailscale.com/docs/reference/connection-types).
- Headscale is a self-hosted control server (https://github.com/juanfont/headscale).
- In Rust, boringtun is userspace WireGuard without a network stack
  (https://github.com/cloudflare/boringtun).

**Open source.**
- **frp** multiplexes with yamux and offers tcp, kcp, quic and websocket
  transports, plus secret "visitor" modes with no public port. Its client
  skips server certificate verification unless configured to check it
  (https://github.com/fatedier/frp).
- **rathole** is Rust with Noise or TLS and mandatory per-service tokens. It
  claims to beat frp, measured on loopback only
  (https://github.com/rathole-org/rathole).
- **chisel** runs SSH over WebSocket, with per-user address regexes
  (https://github.com/jpillora/chisel).
- **bore** opens a new TCP connection per proxied stream, with no
  multiplexing and no encryption (https://github.com/ekzhang/bore).
- **inlets uplink** is explicitly the model of a SaaS reaching customer
  networks: agents dial a WebSocket, and each tunnel's data plane is private
  to the cluster (https://docs.inlets.dev/uplink/).

**Multiplexers.**
- yamux: 12-byte header, 256 KB per-stream window
  (https://github.com/hashicorp/yamux/blob/master/spec.md), with a Rust port
  at https://github.com/libp2p/rust-yamux.
- smux (https://github.com/xtaci/smux).
- quinn: QUIC in Rust (https://github.com/quinn-rs/quinn).

### Routing the browser's traffic into a tunnel

Every vendor uses a proxy setting. Chromium's proxy rules decide what that
means in practice (https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md):

- **Loopback bypass.** Chromium bypasses the proxy for localhost, `127/8`,
  `[::1]` and link-local addresses unless `<-loopback>` is in the bypass
  list. That token does not work with PAC.
- **HTTPS.** HTTPS through an HTTP proxy uses CONNECT, so TLS stays end to
  end, but the proxy sees the hostname.
- **WebSockets.** No `ws://` mapping exists: WebSockets follow the SOCKS or
  HTTPS proxy entries.
- **SOCKS5.** Chromium resolves hostnames at the proxy, which is what an
  internal name needs: the customer side resolves it.
- **DNS leaks.** `--host-resolver-rules="MAP * ~NOTFOUND, EXCLUDE proxyhost"`
  stops local DNS lookups
  (https://www.chromium.org/developers/design-documents/network-stack/socks-proxy/).
- **HTTP/3.** QUIC to the origin cannot pass an HTTP CONNECT proxy, so
  tunnelled traffic falls back to TCP.
- **Per-context proxies.** Playwright sets a proxy per launch or per context
  (https://playwright.dev/docs/network). ferridriver already implements
  per-context proxies on CDP, WebKit and BiDi, but never uses proxy
  credentials, and its test runner applies `use.proxy` only at launch
  (`ferridriver-capabilities.md`).

### Security

**Scope at the agent.** Every vendor enforces scope in the customer-side
agent, not only on the server:
- BrowserStack `--include-hosts`/`--only`;
- Sauce `--deny-domains` and `--proxy-localhost deny`;
- LambdaTest `--allowHosts`;
- Playwright's client-side `ERULESET`;
- cloudflared's catch-all and IP rules.

A compromised or confused server then cannot reach beyond what the customer
named.

**Identity and sharing.**
- Tunnels are identified by name plus owner (`localIdentifier`,
  `tunnelOwner`).
- Sharing is gated by role.

**TLS.** Sauce re-signs TLS by default. BrowserStack refuses to start under
SSL inspection (https://www.browserstack.com/support/faq/local-testing). A
plain CONNECT design keeps customer TLS end to end and is the safer default.

**Abuse.**
- Proofpoint documented TryCloudflare quick tunnels delivering remote-access
  trojans in more than 1,500 messages
  (https://www.proofpoint.com/us/blog/threat-insight/threat-actor-abuses-cloudflare-tunnels-deliver-rats).
- ngrok began requiring a card for TCP endpoints because of malware, and
  antivirus products flag its agent
  (https://ngrok.com/blog/tcp-endpoints-require-verification).
- So a tunnel binary needs authenticated, attributable use, and code signing
  to avoid being flagged.

No tunnel-specific SSRF advisory was found.

**SSRF.** The structural risk is still SSRF in both directions:
- A tenant's browser reaching the vendor's own network or metadata service.
- A tenant reaching another tenant's tunnel.

### Performance

**Head-of-line blocking.**
- Stream multiplexers terminate TCP at both ends, so they suffer
  head-of-line blocking on loss but not TCP-over-TCP meltdown
  (https://www.rfc-editor.org/rfc/rfc9114.html).
- Packet tunnels carried over TCP, such as DERP, can melt down.

**Mitigations.**
- Several parallel connections: Sauce uses 16, cloudflared uses 4.
- QUIC.

**Placement.** Every subresource of a page crosses the tunnel, so the browser
worker must sit in the same region as the tunnel endpoint the customer's
agent reached:
- Sauce makes the region explicit.
- ngrok and Cloudflare pick the nearest PoP.
- Azure places browsers near the client by default
  (https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/how-to-optimize-regional-latency).

## Worker isolation and performance

### Browser process model

**Playwright's default.**
- Each worker is a process with its own browser, and each test gets a fresh
  context (https://playwright.dev/docs/test-parallel).
- Contexts are "fast and cheap to create" and "completely isolated, even when
  running in a single browser"
  (https://playwright.dev/docs/browser-contexts).
- A worker is discarded after any failure.

ferridriver uses tokio-task workers in one process, one browser per worker
and one context per test. It does not restart a worker after a failure
(`ferridriver-capabilities.md`).

**Cloudflare** reuses browsers across requests with a context each. It warns
that contexts "do not coordinate browser-wide operations": one client's
`close()` kills the browser for all
(https://developers.cloudflare.com/browser-rendering/workers-bindings/reuse-sessions/).

**Browserless sizing**
(https://docs.browserless.io/enterprise/docker/best-practices)
- 2 CPU and 4 GB for 5 to 10 concurrent sessions.
- `--shm-size=2g`.
- Scale with more containers rather than more sessions per container.

**Headless modes.** `chrome-headless-shell` is the faster old implementation,
fit for scraping. New headless is the real browser, for faithful testing
(https://developer.chrome.com/blog/chrome-headless-shell). Playwright ships
the shell for headless by default (https://playwright.dev/docs/browsers).

No credible primary benchmark of launch time against context time, or of
memory per browser, was found. Secondary figures disagree widely, so these
should be measured on ferridriver itself.

### Isolation boundaries

**Containers.**
- Chromium's own sandbox inside a container needs a seccomp profile, or
  `SYS_ADMIN` (https://pptr.dev/guides/docker).
- Running as root or with `--no-sandbox` removes the renderer sandbox, and
  Playwright says its image should not visit untrusted sites that way
  (https://playwright.dev/docs/docker).
- Docker's default 64 MB `/dev/shm` crashes Chrome without
  `--disable-dev-shm-usage` or a larger mount.

**gVisor.**
- A userspace kernel. File I/O suffers most, networking next, and CPU-bound
  work least (https://gvisor.dev/docs/user_guide/production/).
- Modal runs sandboxes on it by default, with a VM runtime as an option
  (https://modal.com/docs/guide/sandboxes).
- Whether Chromium's own sandbox works under runsc was not confirmed.

**Firecracker.**
- Boots in under 125 ms with under 5 MiB of overhead per VM, and runs Lambda
  and Fargate (https://firecracker-microvm.github.io/).
- Snapshot restore takes milliseconds
  (https://brooker.co.za/blog/2025/09/18/firecracker).
- Restoring one snapshot more than once duplicates RNG state and secrets, and
  snapshot files are trusted input
  (https://github.com/firecracker-microvm/firecracker/blob/main/docs/snapshotting/snapshot-support.md).
- No GPU passthrough. Headless Chromium on software GL does not need it.

**Who uses what.**
- E2B: a Firecracker VM per sandbox (https://github.com/e2b-dev/infra).
- Vercel Sandbox: a Firecracker VM per sandbox, with an egress firewall.
- Cloudflare Sandbox: a VM per sandbox, one sandbox per user
  (https://developers.cloudflare.com/sandbox/concepts/security/).
- Fly Machines: resume from a memory snapshot in a few hundred milliseconds
  (https://fly.io/docs/reference/suspend-resume/).
- Northflank: Kata with Cloud Hypervisor (https://northflank.com/blog/how-to-sandbox-ai-agents).
- Depot: a fresh EC2 instance per job from a standby pool
  (https://depot.dev/docs/github-actions/overview).
- GitHub-hosted runners: a new VM per job, except 1-CPU runners
  (https://docs.github.com/en/actions/concepts/runners/github-hosted-runners).

### Warm pools, autoscaling and cold start

**Pool-based scaling.**
- ARC: target = `minRunners` + assigned jobs.
- GitLab: keeps `idle_count` warm for `idle_time`, scheduled by cron.
- Buildkite: scales on scheduled jobs every 10 s, because native alarms took
  about 2 minutes (https://pkg.go.dev/github.com/buildkite/buildkite-agent-scaler).
- Selenium's KEDA scaler: reads queued requests by capability.
- EC2 warm pools: keep instances stopped or hibernated and pay only storage
  (https://docs.aws.amazon.com/autoscaling/ec2/userguide/ec2-auto-scaling-warm-pools.html).
- KEDA ScaledJob makes one Kubernetes Job per event
  (https://keda.sh/docs/latest/concepts/scaling-jobs/).

**Image pulls.**
- Pulling is 76% of container start time, yet only 6.4% of the pulled data is
  read (https://usenix.org/node/194431).
- SOCI lazy loading helps images over about 250 MB
  (https://aws.amazon.com/blogs/containers/under-the-hood-lazy-loading-container-images-with-seekable-oci-and-aws-fargate/).

**Cold-start budget.** No vendor publishes one. Each instead names startup
cost as the reason for its design:
- Knapsack: staggered node boot.
- Currents: slow-starting runners.
- Cypress: the 60 s completion grace.
- The Test Engine pool: a persistent runner process.

### Multi-tenant security

**Metadata services.**
- AWS recommends IMDSv2 with hop limit 2 for containers
  (https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/configuring-IMDS-new-instances.html).
  For untrusted code, disabling or hard-blocking the metadata address is
  safer.
- GKE's metadata concealment is deprecated in favour of Workload Identity
  (https://docs.cloud.google.com/kubernetes-engine/docs/how-to/protecting-cluster-metadata).

**Noisy neighbours.** Browserless returns 503 past CPU or memory thresholds.
Karpenter NodePools give per-tenant hardware separation
(https://karpenter.sh/docs/concepts/).

**Self-hosted workers.** GitHub says reused hardware can leak data between
jobs even with JIT runners
(https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions).
A customer's own worker therefore belongs to that customer alone.

### macOS and Safari

- Playwright's WebKit is patched, not Safari. It is closest to Safari on
  macOS (https://playwright.dev/docs/browsers).
- `safaridriver` allows one Safari session per machine
  (https://webkit.org/blog/6900/webdriver-support-in-safari-10/).
- EC2 Mac instances are dedicated hosts with a 24-hour minimum allocation,
  "to comply with the Apple macOS Software License Agreement"
  (https://aws.amazon.com/ec2/instance-types/mac/faqs/).
- Real Safari concurrency therefore means one Mac or macOS VM per session.
  Self-hosted Mac workers are the economical path.

## Pricing and packaging

- **Parallel sessions with unlimited minutes.**
  - BrowserStack Automate: from $59 per parallel per month
    (https://www.browserstack.com/pricing?product=automate).
  - Sauce Labs: from $149 per month for 1 to 5 concurrent sessions
    (https://saucelabs.com/pricing).
  - TestMu (LambdaTest): from $29 per month, with HyperExecute from $159
    (https://www.testmuai.com/pricing/).
  - Moon: $5 per parallel session per month for a self-run grid.
- **Test minutes.** Azure Playwright Workspaces bills per second of cloud
  browser time.
- **Recorded test results.**
  - Cypress Cloud: retries count once, and overage costs $5 to $6 per 1000
    (https://www.cypress.io/pricing).
  - Currents: overage from $4.90 down to $1.98 per 1000 (https://currents.dev/pricing).
- **Check runs.**
  - Checkly: browser runs $6.25 to $6.50 per 1000, with each location and
    each retry counted (https://www.checklyhq.com/pricing/).
  - Datadog Synthetics: $12 per 1000 browser runs
    (https://www.datadoghq.com/pricing/?product=synthetic-monitoring).
- **Browser-hours plus a concurrency cap.**
  - Browserbase: $0.10 to $0.12 per hour, 25 to 100 concurrent
    (https://www.browserbase.com/pricing).
  - Steel: $0.08 to $0.10 per hour (https://steel.dev/pricing).
  - Hyperbrowser: $0.10 per hour.
  - Cloudflare: $0.09 per hour plus $2 per concurrent browser above 10,
    measured as the monthly average of daily peaks
    (https://developers.cloudflare.com/browser-rendering/pricing/).
- **Self-hosted capacity.**
  - GitHub: free, with a postponed fee.
  - Buildkite: $3.50 per agent per month.
  - Testkube: $700 per runner agent per month.

## Architectural lessons

Each lesson names the systems that demonstrate it and why it matters when
monitoring checks, CI suite runs and agent sessions share one execution
model.

1. **One outbound, pull-based worker protocol for every kind of work.**
   - Shown by: Buildkite, GitHub runners, GitLab, Testkube, Checkly's agent,
     and ferricheck's own runner.
   - Why: workers that only dial out work behind NAT and firewalls. A
     customer machine and a vendor machine then run the same binary, and a
     "private location" is simply a self-hosted worker. If checks, suite
     units and sessions all arrive through one claim, capacity, health,
     versions and draining are built once.

2. **Offer, then acknowledge, then lease with heartbeat.**
   - Shown by: Buildkite's assigned and accepted states, GitHub's
     `acknowledge`, GitLab's two-phase commit, which was added after a
     double-ownership race.
   - Why: a job claimed by a worker that crashed before starting must
     return to the queue quickly, and two workers must never both own it.
     ferricheck's lease covers expiry. An explicit acknowledgement shortens
     the gap and gives every kind of work the same exactly-once semantics.

3. **Three tiers of credential: registration, session, job.**
   - Shown by: Buildkite's agent, session and job tokens, GitHub's
     one-hour registration token, RSA keys and job-scoped token, GitLab's
     `glrt-` and `CI_JOB_TOKEN`, Tailscale's ephemeral tagged keys.
   - Why: code that runs a customer's suite must not hold a credential that
     outlives the job, or that can claim other work. A job token, scoped to
     that job's artifacts, secrets and session socket, limits the blast
     radius on vendor workers and customer workers alike.

4. **Jobs carry requirements, workers advertise capabilities, and the
   matcher fails fast on the impossible.**
   - Shown by: Selenium stereotypes and `--reject-unsupported-caps`,
     GitHub `runs-on` labels, GitLab's "must carry all of the job's tags",
     Buildkite queues and tags, REAPI `Platform` properties.
   - Why: browser, OS, region, location, pool (vendor or self-hosted),
     GPU and Safari all become labels. ferricheck matches by location only.
     Agents, CI and monitoring need one matcher, and a request nothing can
     ever serve should fail at once, not wait out a timeout.

5. **Each class of work gets its own queue deadline and full-capacity
   behaviour.**
   - Shown by: Selenium (queue for 300 s), BrowserStack (queue for 15
     minutes, bounded length), Browserbase and Cloudflare (429 at once with
     rate-limit headers), GitHub (24 hours), Checkly private locations
     (drop after 6 minutes), Testkube (queue for an offline runner).
   - Why: a monitoring run that starts late is stale and should be dropped
     and recorded. A CI unit should wait. An agent should get a fast 429
     with `Retry-After`. One queue with per-kind deadlines and priorities
     keeps a CI burst from starving monitoring.

6. **Distribute suites from a dynamic queue, not static shards.**
   - Shown by: Cypress Cloud, Currents, Knapsack queue mode, the Test
     Engine pool and HyperExecute `dynamicAllocation`, against Playwright's
     count-based `--shard`, ferridriver's hash modulo and cucumber-js
     round-robin.
   - Why: static shards finish when the slowest shard does, ignore a
     machine that boots late, and cannot recover a lost machine. A dynamic
     queue fits ferricheck's existing claim loop: a suite run is a parent,
     and its units are claimable rows.

7. **The unit of work is a test group that respects runner semantics.**
   - Shown by: Playwright's `createTestGroups` (serial suites and
     `beforeAll` files stay together), Cucumber's `parallelCanAssign` and
     JVM exclusive resources, Playwright test locks, Currents' file
     granularity.
   - Why: splitting a serial group or a shared `beforeAll` breaks suites,
     and ferridriver's hash shard does exactly that today. The coordinator
     needs the runner's own grouping, from a `--list` style discovery, and
     must honour named locks across machines, which no single-process lock
     can do.

8. **Order by duration history and size leases by cost.**
   - Shown by: Cypress (longest first), Currents (heaviest first), Knapsack
     (slowest first, splitting slow files by example), the Test Engine pool
     (`duration_p90_ms` budgets, prefetch scaled to each worker's speed),
     Cypress spec prioritization (last failures first).
   - Why: the critical path is the longest unit, so it must start first.
     Cost-sized leases amortise claim overhead for short tests without
     stranding long ones. The history needed is the per-test duration
     ferricheck's results already store. Monitoring checks have it too, for
     scheduling inside a location.

9. **Keep the runner process alive across leases.**
   - Shown by: the Test Engine pool's `pool exec` against `pool consume`,
     and Currents' "each pull starts a fresh Playwright process", which runs
     `globalSetup` once per pull and fragments reports.
   - Why: start-up (bundling, VM creation, browser launch) dominates short
     tests. ferridriver bundles once and keeps browsers per worker, so it
     should take a stream of assignments into one live process, a "test
     from queue" mode, rather than being spawned per lease. The same live
     process can serve monitoring checks that share a bundle.

10. **Stream results per unit, with attempt and worker identity, and merge
    on the server.**
    - Shown by: Playwright blob reports and `merge-reports`, Cucumber
      messages (`attempt`, `workerId`, `willBeRetried`), Buildkite's
      sequenced, idempotent log chunks.
    - Why: a run spread over 50 machines must look like one run while it is
      still going. ferridriver's blob already holds an `events.jsonl`. Made
      the wire format, it lets the control plane ingest events as they
      happen, deduplicate retried chunks, and reconcile duplicate attempts,
      which ferridriver's `merge-reports` does not. The same events can
      drive the live step view monitoring already has.

11. **Retry in place, reassign only on infrastructure loss, and keep the two
    causes apart.**
    - Shown by: Playwright, which retries in a fresh worker on the same
      machine. The Test Engine pool's local retries create no scheduler
      attempts, and a retried Knapsack node reruns its own failures.
      Currents reassigns on an eviction signal. ferricheck's monitoring has
      `retryElsewhere`, and `platform` errors never count against the
      target.
    - Why: a test failure retried on another machine costs a cold start and
      hides nothing. A lost worker's units must move. ferricheck's split
      between check errors and platform errors is the right primitive.
      Extended to suite units, it lets one rule serve all three workloads:
      platform loss releases the lease, and a test failure retries locally.

12. **Cancellation stops handing out work and escalates signals inside the
    worker.**
    - Shown by: Cypress auto-cancel and Currents
      `--pwc-cancel-after-failures` (in-flight units finish, flaky tests do
      not count), Buildkite (SIGTERM, 10 s, SIGKILL, 5 s for the log),
      GitHub (SIGINT, SIGTERM, kill, server backstop at 5 minutes).
    - Why: fail-fast across shards, a user's cancel, and an agent session's
      budget are the same operation. ferricheck's claim response already
      lists cancelled jobs. A suite needs a run-level cancel that also stops
      handout, and the runner needs a bounded escalation so artifacts still
      upload.

13. **Run identity is idempotent and includes the CI attempt.**
    - Shown by: Cypress and Currents `--ci-build-id` (derived from CI
      variables, attempt included), Sorry-Cypress (`md5(ciBuildId +
      projectId)`, first machine creates and the rest join), Knapsack
      (`node_build_id`, `fixed_queue_split`).
    - Why: N CI machines starting at once must converge on one run without
      a coordinator step, and a rerun must not merge into a finished run.
      ferricheck's `Idempotency-Key` layer is the mechanism. The key should
      come from the CI identity, which OIDC claims can supply.

14. **One flake model, one stable test identity, and quarantine that still
    runs.**
    - Shown by: Playwright's `flaky` outcome and `TestCase.id`, Buildkite
      and Trunk (pass and fail on the same SHA), BrowserStack smart tags,
      Datadog Early Flake Detection, Trunk quarantine (runs, then rewrites
      the exit code, failing safe), Buildkite muting preferred to skipping.
    - Why: ferricheck already marks monitoring runs flaky and mutes checks
      with an owner. Using the same definitions, keyed by project, file and
      title, gives suites and checks one flake rate, one quarantine
      mechanism, and one history feeding both the ordering in lesson 8 and
      the alerting.

15. **Support both remote-browser and shipped-runner execution on the same
    workers.**
    - Shown by: Azure, BrowserStack's endpoint, Moon and the agent session
      APIs (remote browser), against saucectl and HyperExecute (shipped
      runner), with Azure itself recommending sharding because the client
      CPU becomes the bottleneck.
    - Why: agents and "run my local suite against cloud browsers" need the
      remote model. Large CI suites and monitoring want the shipped model
      for speed. A worker that can either run a bundle or expose a browser
      session serves all three from one fleet. The session is just another
      job kind that holds a lease while it lives.

16. **Route long-lived sessions with a stateless router plus a session
    map.**
    - Shown by: Selenium's Router and Session Map, Moon's stateless
      service, Cloudflare's reattach-by-session-id, Browserbase `keepAlive`
      reattach, ferricheck's recording relay (the runner's replica holds
      the session, others relay with a sealed token).
    - Why: an agent's CDP or MCP connection, a remote-browser test's
      WebSocket and a live view can land on any replica. ferricheck already
      solved this once for recordings. Generalised into a session map
      (session to worker and replica), it carries every interactive kind.
      A session also needs an explicit release, an idle timeout and a hard
      timeout, so a dropped client does not bill until expiry.

17. **Ship code as content-addressed layers with upload-only-what-is-missing,
    and cache dependencies by lockfile.**
    - Shown by: REAPI (`FindMissingBlobs`, Merkle input roots, action
      cache), HyperExecute (`differentialUpload`, `cacheKey` on a checksum),
      Turborepo (signed artifacts), `actions/cache` and GitLab
      `key:files`, pinned Playwright images.
    - Why: a CI run uploads sources that differ by a few files per commit,
      while a monitoring check is one small script. Both fit a
      content-addressed store. Dependencies keyed by lockfile and browsers
      keyed by ferridriver version make workers warm, and reruns become
      reproducible from digests. ferridriver needs a prebuilt-bundle mode
      and a path-independent cache key for this to pay off.

18. **Authenticate CI by OIDC federation and release secrets by claims.**
    - Shown by: GitHub and GitLab ID tokens, Buildkite OIDC and secret
      access policies over pipeline and queue claims, GitHub environment
      secrets released only after protection rules pass, Vercel Sandbox
      brokering credentials outside the sandbox. The CircleCI, Codecov and
      Travis incidents show what long-lived keys cost.
    - Why: a CI job should hold no ferricheck API key. Secrets already reach
      only the claimed job in ferricheck. Adding claim conditions (project,
      environment, worker pool, CI ref) prevents an untrusted pull request
      or a shared vendor worker from receiving production credentials.
      Redaction stays best effort.

19. **Tunnel agents keep several multiplexed outbound connections, prefer
    QUIC, and pool by name.**
    - Shown by: Sauce Connect 5 (HTTP/2, up to 16 connections of 256
      streams, `--tunnel-pool`), cloudflared (QUIC with HTTP/2 fallback, 4
      connections to 2 datacentres, replicas), ngrok (muxado over one TLS
      session), BrowserStack (WebSocket with a legacy fallback).
    - Why: one TCP connection carrying every subresource suffers
      head-of-line blocking and has no redundancy. In Rust, quinn for QUIC
      with an h2 or WebSocket fallback through corporate proxies covers it.
      Named pools give rolling restarts, but a member's in-flight streams
      die with it, so pool failures must surface as platform errors, not
      test failures.

20. **Send browser traffic into the tunnel through a per-context proxy that
    resolves names on the customer side.**
    - Shown by: Playwright `exposeNetwork` (a per-connection SOCKS5 proxy
      over the test's own WebSocket, `<-loopback>`), Chromium's proxy rules
      (SOCKS5 resolves remotely, WebSockets follow SOCKS),
      `--host-resolver-rules` to stop DNS leaks, tsnet `Loopback()` SOCKS5.
    - Why: internal names resolve only inside the customer network, and
      loopback is bypassed unless told otherwise. A per-context proxy, which
      ferridriver already sets on three backends, lets one worker serve a
      tunnelled context without touching the host's network. Playwright's
      design proves the tunnel can share the test's control connection,
      which is the cheapest path for "remote browsers, local app" from CI.

21. **Enforce tunnel scope at the agent and key tunnels to an owner.**
    - Shown by: BrowserStack `--include-hosts`/`--only` and
      `localIdentifier`, Sauce `--deny-domains`, `--proxy-localhost deny`
      and `tunnelOwner`, Playwright's client-side `ERULESET`, cloudflared's
      mandatory catch-all, chisel's per-user regexes. Abuse of TryCloudflare
      and ngrok shows what anonymous tunnels attract.
    - Why: a tunnel is a door into a customer network operated from the
      vendor's side. The customer's agent must refuse anything outside the
      hosts it was started with. The server must bind a tunnel to one
      project, so only that project's jobs can name it. A ferricheck runner
      inside the network already is a private location. A tunnel matters
      when the browser must be vendor-hosted (Safari, scale, agents) but
      the target is private, so one agent binary that can be worker,
      tunnel, or both avoids two products.

22. **Untrusted code gets a VM boundary per job, and the browser keeps its
    own sandbox.**
    - Shown by: E2B, Vercel Sandbox, Lambda and Fly (Firecracker), Northflank
      (Kata), Modal (gVisor), GitHub-hosted runners and Depot (fresh VM per
      job), Playwright's warning against root or `--no-sandbox` for
      untrusted sites, GitHub's warning that reused self-hosted hardware
      leaks between jobs.
    - Why: customer specs, Cucumber steps and agent-driven pages are all
      untrusted on a vendor worker, and ferrijs's permission realm is "not
      process isolation". The boundary should be the job, and so the
      tenant. Inside it, one browser per worker with one context per test
      is safe. Sharing a browser across tenants is not, as Cloudflare's
      browser-wide `close()` shows. Self-hosted workers belong to one
      customer.

23. **Scale warm pools on queue depth by capability, with scheduled
    minimums.**
    - Shown by: ARC (`minRunners` plus assigned jobs), GitLab
      (`idle_count`, `idle_time`, cron `periods`), Buildkite's scaler (10 s
      polling, because cloud alarms took about 2 minutes), Selenium's KEDA
      scaler (queue filtered by stereotype), EC2 warm pools, Firecracker
      snapshot restore.
    - Why: monitoring is a steady, predictable base load, CI arrives in
      bursts, and agent sessions are interactive and latency-sensitive.
      Exporting queued and in-flight counts per label set (ferricheck's
      claim already returns `queued`) lets every pool scale on the same
      signal. The monitoring base load keeps a warm pool busy, which makes
      it cheaper for CI and agents to share.

24. **Workers write artifacts straight to object storage through presigned
    URLs.**
    - Shown by: Testkube (only the control plane holds storage keys, and
      everything else gets presigned URLs), Buildkite (artifacts to the
      customer's own bucket), Moon and Selenium video sidecars to S3, Azure
      (reports into the customer's storage account).
    - Why: a CI run of thousands of tests produces traces and videos orders
      of magnitude beyond a monitoring check. Streaming them through API
      replicas, as runner artifact PUTs do today, would make the control
      plane the bottleneck. Presigned uploads also allow
      bring-your-own-bucket for data residency.

25. **Meter the scarce resource and price self-hosted capacity separately.**
    - Shown by: BrowserStack, Sauce and Moon (parallel sessions), Azure
      (test minutes), Cypress and Currents (recorded results),
      Browserbase, Steel and Cloudflare (browser-hours plus concurrency),
      Checkly and Datadog (runs), Buildkite and Testkube (per self-hosted
      agent).
    - Why: one execution model makes one meter possible. Count
      worker-seconds by label on vendor workers, and concurrency slots on
      self-hosted ones. Count results and runs for the analytics value.
      Checks, suite units and sessions then convert to the same unit
      without a separate pricing model per product.
