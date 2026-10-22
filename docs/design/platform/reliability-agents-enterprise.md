# Reliability, agents and enterprise adoption (2026-10-22)

The four reports beside this one cover what vendors offer feature by feature:
check types, authoring, results UX, bulk control, CLI and CI. This one asks
three different questions:

- What makes a ferricheck verdict trustworthy: low flake, an alert that
  means the target is broken, and evidence that reproduces?
- What does an AI agent need to drive ferricheck end to end without a human
  translating for it?
- What does an enterprise security, platform or procurement team require
  before it lets ferricheck in?

Every claim about ferricheck comes from the code at `54d5520`. Every claim
about a vendor carries its source URL. Where a vendor page could not be
confirmed, the text says so.

## What the research says, in short

- **ferricheck's own failures page the customer.** A run the runner could not
  judge (`error`: the runner died mid-run, the job could not be prepared, the
  script defines no tests) counts as a failure. It opens incidents, notifies
  PagerDuty and lowers uptime. Checkly's result schema separates `hasErrors`
  (its backend failed) from `hasFailures` (the target failed), and Trunk,
  Grafana and Catchpoint each drop data they cannot attribute rather than
  count it against the customer.
- **Retries stay where they failed.** A retry is queued at the same location.
  Checkly's default retries once, immediately, from a different location;
  Datadog and Catchpoint retry in place. Retrying elsewhere is what tells a
  regional network blip from an outage.
- **The MCP specification moved underneath ferricheck.** The 2026-07-28
  revision removed protocol sessions, moved tasks into an extension, and
  deprecated Dynamic Client Registration. ferricheck's MCP server keeps
  sessions in each replica's memory, which breaks behind a load balancer
  without stickiness. It returns pretty-printed text with no
  `structuredContent`, and it authenticates only with org-wide API keys.
- **Enterprise identity is the largest gap.** There is no SAML, no generic
  OIDC, no SCIM, no MFA for password accounts, no project-scoped roles, and
  no scoped API keys. Checkly, the closest competitor, also lacks SCIM and
  cannot enforce SSO, so this is a place to lead rather than catch up.
- **ferricheck already does some things better than the leaders.** Its
  webhook signature covers the timestamp (Checkly's does not; Datadog has no
  HMAC at all). It self-hosts as one binary on Postgres (Checkly, Datadog,
  Grafana SM and Better Stack are SaaS-only for the control plane). Its
  audit log is written inside the same transaction as the change. Its
  deploy has a dry run.

## What ferricheck has today

### Reliability

- Run statuses are `passed`, `degraded`, `failed`, `error`
  (`crates/ferricheck-core/src/model.rs`). `RunStatus::is_failure` treats
  `error` like `failed`, so it feeds `failureThreshold`, the hourly rollup's
  `failures` column and incidents (`engine/record.rs:148`, `:332`). The
  scheduler records "The runner stopped responding while running this check"
  as an `error` run (`engine/scheduler.rs:287`).
- Retries have a delay and fixed, linear or exponential backoff capped at 600
  seconds (`ferricheck-core/src/policy.rs`). The retry job copies the failed
  attempt's `location_id` (`engine/record.rs:117`), so it always runs from
  the same location.
- `locationQuorum`, round robin, `failureThreshold` and `recoveryThreshold`
  exist. Maintenance windows suppress notifications, not runs.
- The browser executor passes `retries = 0` to ferridriver
  (`ferricheck-runner/src/exec/browser.rs:70`), so ferridriver's own `flaky`
  outcome never appears. ferridriver supports `repeatEach`, `failOnFlaky`,
  HAR recording and `routeFromHAR` replay; ferricheck uses none of them.
- The AI diagnosis can label a failure `flaky` ("Timing-dependent" in the web
  app), but nothing computes a flake rate across runs.
- Runs store `check_version` but not the runner, runner version, ferridriver
  version or browser version. The job row knows the runner, and jobs are
  deleted two days after they finish (`engine/maintenance.rs:24`), so that
  link is gone for any run older than two days.

### Agents

- `/mcp` (`crates/ferricheck-server/src/mcp.rs`) exposes 21 tools that
  forward to the HTTP API in-process: list and get checks, runs, incidents,
  projects, locations; create, update, pause, resume, mute; `test_check` plus
  `get_job`; `trigger_checks` plus `get_batch`; `deploy` with `dry_run`;
  acknowledge and resolve incidents; `diagnose_run`. Input schemas embed the
  API's own OpenAPI schemas.
- Read tools carry `readOnlyHint`. No tool declares `destructiveHint`,
  `idempotentHint` or an `outputSchema`; every result is one text block of
  pretty-printed JSON. API errors become protocol errors
  (`ErrorData::invalid_request`), not `isError` tool results.
- Authentication is an org API key (`fck_...`) with one of three roles. Every
  tool call first calls `/api/v1/whoami` to find the organization.
- The transport is rmcp 3.5.1 with `LocalSessionManager` and the default
  `legacy_session_mode: true`, so a client on a pre-2026-07-28 protocol gets
  a session held in one replica's memory.
- No resources, prompts, artifact access, draft tools, or delete tools.
- Long-running work is poll-only: `get_job`, `get_batch`. SSE `/events`
  exists for the web app. Outbound webhooks fire only for incident events.
- No `Idempotency-Key` on any endpoint. Check updates carry an optimistic
  `version`.
- The runner already redacts secrets from everything it reports, using
  ferridriver's `Redactor` (`ferricheck-runner/src/secrets.rs`), and the live
  progress reporter (`exec/live.rs`) streams steps while a test runs.

### Enterprise

- Sign-in: email and password (Argon2id), GitHub and Google OAuth with PKCE
  (`api/oauth.rs`). No SAML, no generic OIDC, no SCIM, no TOTP or passkeys.
- Roles: `owner`, `admin`, `member`, `viewer`, per organization
  (`migrations/0001_init.sql`, `memberships`). Projects exist but carry no
  membership. API keys hold a role (at most admin, never above their creator)
  and an optional expiry; they belong to the organization, not to a person,
  and have no scopes.
- Audit: `audit_log` rows are written in the caller's transaction for 34
  actions (checks, projects, channels, secrets, keys, members, runners,
  locations, maintenance, status pages, deploy, export, incidents). Not
  audited: sign-in and its failures, session revocation, manual and API runs,
  trial runs, AI drafts and diagnoses, billing changes. `actor_user` is
  `ON DELETE SET NULL` and the actor's name is only joined at read time, so
  deleting a user erases who did what. Admins page through it in the app;
  there is no export, no stream, and no retention setting.
- Private locations: org-owned locations, per-runner tokens, outbound-only
  long poll, capacity reported per runner. HTTP checks verify TLS against
  `webpki_roots` only (`exec/http.rs:610`), so an internal service signed by
  a corporate CA fails verification. No client certificates (mTLS). Proxy
  support for the runner's control-plane connection is undocumented.
- Secrets: AES-256-GCM under one `FERRICHECK_SECRET_KEY`, with no key id in
  the ciphertext, so the key cannot be rotated. No external secret backend.
- Notifications: email, Slack, Discord, Teams, signed webhook
  (`X-Ferricheck-Signature: t=<unix>,v1=<hmac>` over `t.body`), PagerDuty
  Events v2 with `dedup_key` set to the incident id. Up to 8 attempts with
  exponential backoff, claimed with `SKIP LOCKED`.
- Rate limiting: a per-replica fixed window on sign-in, signup and reset
  (`limiter.rs`). Nothing on the API.
- Observability of the platform: Prometheus `/metrics`, unauthenticated.
  No OpenTelemetry, no `traceparent` on check traffic.
- Retention: one global `FERRICHECK_RETENTION_DAYS` for runs plus plan
  limits for artifacts; hourly rollups 400 days.
- HA: every loop claims with `FOR UPDATE SKIP LOCKED`; `FERRICHECK_ROLE=api`
  splits serving from background work. Postgres is the single stateful
  dependency.

## Reliable results

### A verdict needs to say whose fault it was

The most consequential reliability fix is not about flake at all. A
monitoring verdict has three outcomes: the target works, the target is
broken, or the monitor could not tell. Vendors that get this right keep the
third out of alerts and out of the customer's numbers.

- Checkly's check result schema has `hasErrors` ("an internal error occurred
  in Checkly's backend") distinct from `hasFailures` (assertions, timeouts,
  script errors), plus `attempts` and `resultType` FINAL, ATTEMPT or ALL.
  https://www.checklyhq.com/docs/api-reference/check-results/retrieve-a-check-result
- Trunk marks an upload where more than 80% of tests fail as "Upload Skipped
  Due to Infrastructure Error" and excludes it from detection and metrics.
  https://docs.trunk.io/flaky-tests/infrastructure-failure-protection
- Grafana omits a time point whose results arrive late from the uptime
  denominator instead of counting it as up or down.
  https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/analyze-results/uptime-and-reachability/
- Catchpoint's "Verify Test on Failure" reruns from the same node, and the
  first failed run "will not be included in performance charts, reports, or
  alerts". It does not reverify HTTP 4xx and 5xx.
  https://docs.catchpoint.com/docs/web-test
- Datadog's CI integration leaves `fail-on-critical-errors` false by default,
  so rate limits, auth failures and Datadog infrastructure issues do not fail
  the job unless you opt in.
  https://docs.datadoghq.com/continuous_testing/cicd_integrations/github_actions
- Datadog has a separate "No Data" monitor state when no location reported in
  the window, with an overloaded private location as a listed cause.
  https://docs.datadoghq.com/synthetics/guide/how-synthetics-monitors-trigger-alerts

For ferricheck, `error` already exists as a status; it only needs to mean
what its doc comment says ("the check could not be judged at all"). An
`error` from runner loss or job preparation should be retried at once on
another runner or location, should not advance `failureThreshold`, should
not open an incident, and should be excluded from uptime. A script that
defines no tests or does not compile is different: that is the customer's
check failing to run, and it should notify the check's owner as a check
problem rather than page on-call as an outage. Location health (no runner
seen, queue age, slots exhausted) becomes its own alert to the org's admins.

### Retries, flake and quorum

- Checkly's default with no strategy set is `singleRetry` with
  `baseBackoffSeconds: 0` and `sameRegion: false`: one immediate retry from a
  different location. Strategies are none, single, fixed, linear and
  exponential with `maxRetries` 1 to 10 and `maxDurationSeconds` up to 600;
  `onlyOn: 'NETWORK_ERROR'` retries only ECONNRESET, ENOTFOUND, ETIMEDOUT,
  EAI_AGAIN and ECONNREFUSED.
  https://www.checklyhq.com/docs/constructs/retry-strategy/ ,
  https://www.checklyhq.com/docs/communicate/alerts/retries/
- Checkly's Retry Insights stores every attempt and the final result; before
  it, only the retry's errors were shown, hiding why the first attempt
  failed.
  https://www.checklyhq.com/blog/using-retry-insights-to-identify-flaky-checks
- Datadog retries in place and, in the total evaluation, "only the final
  retry is taken into account". Its alert fires only when at least n
  locations failed at the same moment within the window, and the timer
  resets if any condition stops holding.
  https://docs.datadoghq.com/synthetics/guide/synthetic-test-retries-monitor-status
- Grafana's guidance: do not alert on a single probe, and do not alert
  directly on a flapping gauge because it resets the `for` duration; use
  `sum_over_time` or `avg_over_time`.
  https://grafana.com/blog/best-practices-for-alerting-on-synthetic-monitoring-metrics-in-grafana-cloud/
- Flake definitions converge on "passed and failed for the same code".
  - Datadog: "both a passing and failing status across multiple test runs
    for the same commit". https://docs.datadoghq.com/tests/flaky_tests/
  - Cypress: fail then pass across retries, banded Low (above 0 to 10%),
    Medium (to 50%) and High (above 50%).
    https://docs.cypress.io/cloud/features/flaky-test-management
  - BrowserStack: passes on retry in the last 10 runs, or flips in more
    than 50% of the last 10.
    https://www.browserstack.com/docs/test-reporting-and-analytics/features/smart-tags
  - Trunk: pass on retry on the same commit, recovered after 7 clean days
    by default. https://docs.trunk.io/flaky-tests/detection/pass-on-retry-monitor
- For a monitor, "the same code" is the same `check_version` against the
  same deployed target. A pass on retry of the same version is the flake
  signal ferricheck can compute from data it already has, once every
  attempt is kept and linked by `retry_of`.
- Quarantine in CI tools means "runs, but failures do not break the build"
  (Datadog Flaky Test Management states Active, Quarantined, Disabled,
  Fixed, https://docs.datadoghq.com/tests/flaky_management/; Currents
  quarantine reports the test as skipped,
  https://docs.currents.dev/guides/currents-actions/reference/actions). For
  a monitor the equivalent is a mute with a reason and an owner, which
  ferricheck almost has.
- Trunk opens a Jira or Linear ticket when a test turns flaky or broken,
  reopens it on regression and closes it when healthy.
  https://docs.trunk.io/changelog/2026-07-31-flaky-tests-automatic-ticketing
- Self-healing hides regressions. Datadog recomputes locators after any
  passing run and warns to keep assertions so a change is not "validated by
  accident" (https://docs.datadoghq.com/synthetics/browser_tests/advanced_options/);
  Playwright's healer can end with "a skipped test if the healer believes
  that functionality is broken" (https://playwright.dev/docs/test-agents).
  ferricheck's rule that repairs are proposed as a diff and assertions are
  never healed is the right one and should stay.

### Evidence that reproduces

- A comparison is only valid between like runs. Datadog's Compare
  Screenshots diffs a failure against the last success only if the test
  version, start URL, device, browser and run type all match.
  https://docs.datadoghq.com/synthetics/browser_tests/test_results/
  ferricheck has `check_version` on runs but loses the runner after two days
  and never records the ferridriver or browser build, so "it broke after the
  runner upgrade" cannot be answered.
- Checkly pins private location agent versions to runtimes (agent 8.0.0
  supports runtime 2026.04 only).
  https://www.checklyhq.com/docs/platform/private-locations/agent-configuration/
- Playwright traces, which ferridriver records in the same format, already
  hold DOM snapshots per action, a screencast filmstrip, network and console.
  https://playwright.dev/docs/trace-viewer . HAR replay matches URL and
  method strictly (https://playwright.dev/docs/mock), which makes "replay the
  failing run's network against the current script" possible for diagnosis.
- Cypress Test Replay does not capture cookies, storage, WebSockets or SSE,
  and records on Chromium only.
  https://docs.cypress.io/cloud/features/test-replay . Traces plus HAR cover
  more.
- `toHaveScreenshot` waits for two identical consecutive screenshots and
  defaults to disabled animations, hidden caret and threshold 0.2
  (https://playwright.dev/docs/api/class-pageassertions). Checkly's visual
  checks are Chromium-only and do not say how baselines differ per location
  (https://www.checklyhq.com/docs/browser-checks/visual-regression-snapshot-testing/).
  Baselines should be keyed by check version, browser and device, and
  probably by location.

### Timing and noise

- Datadog says step duration "should not be used to measure web application
  performance, it reflects the time needed for reliable test execution".
  https://docs.datadoghq.com/synthetics/troubleshooting/ . ferricheck's
  performance check measures Web Vitals under a trace, which is the right
  basis; browser check durations should be labelled as execution time.
- Durations should come from a monotonic clock; `Date.now()` "is subject to
  system clock skew". https://www.w3.org/TR/hr-time-3/
- Datadog lists page crashes, slow runs and OOM kills as signs of "resource
  exhaustion on private location workers" and clock drift as a cause of 403s.
  https://docs.datadoghq.com/synthetics/troubleshooting/ . Catchpoint warns
  against burstable VMs for browser tests.
  https://docs.catchpoint.com/docs/catchpoint-enterprise-nodes-prerequisites .
  A runner should report its own load and memory pressure with each result
  so a slow run on a saturated runner is not read as a slow target.

## Agents driving ferricheck end to end

### The MCP protocol has moved

- Specification 2026-07-28 removes protocol sessions and the `initialize`
  handshake, moves tasks to the extension `io.modelcontextprotocol/tasks`,
  replaces server-to-client elicitation and sampling with Multi Round-Trip
  Requests, removes SSE resumability, carries `traceparent` in `_meta`,
  requires `Mcp-Method` and `Mcp-Name` headers, and deprecates Dynamic Client
  Registration in favour of Client ID Metadata Documents.
  https://modelcontextprotocol.io/specification/2026-07-28/changelog
- rmcp 3.5.1, which ferricheck uses, already serves 2026-07-28 requests
  statelessly; `legacy_session_mode` (default true) governs older clients.
  Every ferricheck tool forwards the caller's `Authorization` header to the
  API and keeps nothing between calls, so the session buys nothing and costs
  correctness across replicas. Turning it off is a one-line change in
  `mcp::service`.
- Structured output: when a tool declares `outputSchema`, its
  `structuredContent` must conform, with a text copy for older clients;
  `resource_link` points at large artifacts instead of inlining them.
  Validation errors should come back as `isError: true` results so the model
  can correct itself (SEP-1303).
  https://modelcontextprotocol.io/specification/2025-11-25/server/tools ,
  https://modelcontextprotocol.io/specification/2025-11-25/changelog
- Authorization: Protected Resource Metadata (RFC 9728), a 401 with
  `WWW-Authenticate`, PKCE, the RFC 8707 `resource` parameter, audience
  validation, no token passthrough.
  https://modelcontextprotocol.io/specification/2025-06-18/basic/authorization .
  2025-11-25 added CIMD and incremental scope consent; 2026-07-28 deprecates
  DCR and adds RFC 9207 `iss` validation.
- Credentials must never be collected through form elicitation; URL mode,
  opened where the model cannot read it, is required.
  https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation

### Tools, permissions and confirmation

- Checkly's remote MCP has 49 tools, 15 OAuth scopes (for example
  `checkly:checks:run`, `checkly:rca:run`), and filters tools out of
  `tools/list` when the session lacks the permission, then rejects the call
  anyway. `delete-check` returns a confirmation handle and deletes only when
  the client passes it back. Secrets come back as `null`.
  `list-check-results` omits logs, traces and screenshots to keep context
  small; `fetch-check-result-asset` returns an asset inline or as a link.
  https://www.checklyhq.com/docs/ai/mcp-server/tools/ ,
  https://www.checklyhq.com/docs/ai/mcp-server/security-and-permissions .
  It accepts only Checkly-approved static OAuth clients and rejects DCR.
  https://www.checklyhq.com/docs/ai/mcp-server/setup
- Checkly's agent-aware CLI detects agents from environment variables, offers
  `--output json|md|table`, and on critical commands exits with code 2 and a
  JSON envelope `{"status":"confirmation_required", changes[],
  confirmCommand}`. https://www.checklyhq.com/blog/agentic-cli/
- Datadog's remote MCP selects toolsets per connection (`?toolsets=`),
  layers `mcp_read`/`mcp_write` permissions over resource permissions plus an
  org-wide "MCP Write Access" switch, records every tool call in Audit Trail
  with tool, arguments, user and MCP client, and lets most tools take
  `max_tokens`. https://docs.datadoghq.com/mcp_server/setup/ ,
  https://docs.datadoghq.com/bits_ai/mcp_server/
- Grafana's `mcp-grafana` has `--disable-write` with per-tool opt-back, and
  re-reads a token file on every request so rotation needs no restart.
  https://github.com/grafana/mcp-grafana . PagerDuty's server is read-only
  unless started with `--enable-write-tools`.
  https://github.com/PagerDuty/pagerduty-mcp-server
- Sentry reserves `Bearer` for MCP OAuth and takes explicit tokens as
  `Sentry-Bearer`. https://github.com/getsentry/sentry-mcp
- Gap: ferricheck's agent identity is an org API key with a coarse role. An
  agent that should only triage incidents can also deploy. There is no
  record of which MCP client acted, no write switch, and no confirmation for
  `deploy` beyond an optional dry run the agent may skip.

### Long-running work, idempotency and budgets

- MCP tasks (2025-11-25): `execution.taskSupport`, `ttl`, `pollInterval`,
  statuses working, input_required, completed, failed, cancelled; tasks bound
  to the auth context.
  https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/tasks .
  The 2026-07-28 extension drops `tasks/result` and `tasks/list` and lets a
  server return task handles unsolicited.
- mabl's authoring is async (`mabl_authoring_initiate`, then
  `mabl_authoring_status`); Checkly's Rocky root cause is a POST that returns
  an id to poll, and alerts wait about 45 seconds for it.
  https://docs.mabl.com/docs/mabl-mcp/mabl-mcp-overview.md (from a search
  snippet), https://checklyhq.com/docs/resolve/ai-root-cause-analysis/overview
  (from a search snippet)
- Browser Use v4 runs take `outputSchema`, `maxCostUsd` and `keepAlive`,
  reject unknown fields, return 409 for an active run and 429 for
  concurrency, and stream events through an `after` cursor. A client timeout
  does not cancel the server-side run. Its webhooks may deliver duplicates.
  https://docs.browser-use.com/cloud/api-v4/runs/create-run.md ,
  https://docs.browser-use.com/cloud/agent/observability.md ,
  https://docs.browser-use.com/cloud/guides/webhooks.md
- Stagehand's agent defaults to `maxSteps` 20 and returns `actions[]` with
  reasoning, URL and timestamp, and token `usage`.
  https://docs.stagehand.dev/v3/basics/agent
- Stripe's `Idempotency-Key`: up to 255 characters, the first response
  (including a 500) is replayed, a parameter mismatch errors, keys expire
  after 24 hours. https://docs.stripe.com/api/idempotent_requests . None of
  Browserbase, Browser Use, Steel, Anchor, Hyperbrowser or Kernel documents
  one.
- Gap: an agent that times out on `trigger_checks` and retries starts a
  second batch; on `create_check` it creates a duplicate. `run_check` and
  `test_check` return ids the agent must poll; there is no task, webhook or
  event stream it can wait on. `diagnose_run` spends model tokens with no
  budget and no record of cost.

### Agent browser sessions

The other reports cover live view and recordings for humans. For agents,
the same infrastructure becomes a product: a browser the agent drives,
placed where the customer's app is reachable, that ends as a check.

- Browserbase sessions take `timeout` 60 to 21600 seconds, `keepAlive`,
  persisted `context`, `allowedDomains`, region and proxies; status PENDING,
  RUNNING, ERROR, TIMED_OUT, COMPLETED. Live view is interactive with
  read-only done client-side by CSS. Recordings are per-tab HLS video,
  signed segments expiring after 6 hours.
  https://docs.browserbase.com/reference/api/create-a-session ,
  https://docs.browserbase.com/features/session-live-view ,
  https://docs.browserbase.com/features/session-replay
- Kernel makes live view non-interactive server-side with `?readOnly=true`
  and parks idle browsers in a zero-cost standby after 5 seconds.
  https://kernel.sh/docs/browsers/live-view.md ,
  https://kernel.sh/docs/browsers/standby.md
- Anchor pauses an agent for a human with `humanIntervention: true`, emits
  `intervention.requested` with a live view URL, and resumes on
  `intervention.resolved`. Its Action Index replays proven actions with "no
  AI agent involved". https://docs.anchorbrowser.io/agentic-browser-control/human-in-the-loop.md ,
  https://docs.anchorbrowser.io/advanced/action-index.md
- Steel's `inactivityTimeout` is off by default, so a stalled client bills
  until the hard timeout.
  https://docs.steel.dev/overview/sessions-api/session-lifecycle
- Playwright MCP defaults to accessibility snapshots, adds coordinate tools
  only with `--caps=vision`, seeds isolated sessions from `--storage-state`,
  and redacts values from a dotenv file with `--secrets`.
  https://github.com/microsoft/playwright-mcp . Microsoft now also ships
  `playwright-cli`, which writes snapshots to files rather than into context
  and is pitched as more token-efficient for coding agents.
  https://github.com/microsoft/playwright-cli
- Checkly is retiring Agentic Checks on 2026-12-01 and points users back to
  API, Browser and Playwright checks.
  https://www.checklyhq.com/docs/detect/synthetic-monitoring/agentic-checks/overview/
  Datadog's Bits Testing (preview) explores a URL and generates browser,
  HTTP and network tests a human accepts.
  https://docs.datadoghq.com/synthetics/bits_testing/ (from a search snippet)
- ferridriver already has most of the pieces: `ferridriver-mcp` is a library
  built to be composed with extra tools and state; `ferridriver-session`
  publishes a live browser for another process to reattach; screencast works
  across backends; traces and redaction exist. What is missing is the
  ferricheck side: a session job kind on a runner (so it can sit in a private
  location), a relay for the agent's tool calls and the screencast, a
  server-enforced read-only versus interactive live view, a time and idle
  budget, and "save what you did as a check" through the existing draft
  flow.

### Credentials for agents

- Stagehand `variables`: the model sees names and descriptions, writes
  `%name%`, and the value is substituted at action time, never logged or
  returned. https://docs.stagehand.dev/v3/basics/agent
- Steel's Credentials API stores credentials per exact origin with an
  optional TOTP secret, injects them with `autoSubmit`, `blurFields` (so a
  vision model cannot read the filled field) and `exactOrigin`, encrypts each
  with AES-256-GCM wrapped by an org KMS key with org and origin as AAD.
  https://docs.steel.dev/overview/credentials-api/overview
- 1Password Secure Agentic Autofill injects credentials just in time after a
  human approves on a device, over an encrypted channel, so the secret never
  enters the model's context.
  https://1password.com/blog/closing-the-credential-risk-gap-for-browser-use-ai-agents
  (from a search snippet)
- Browser Use admits its aliases "do not guarantee that the agent cannot see
  the value" once typed. https://docs.browser-use.com/cloud/guides/secrets.md
- ferricheck's `{{NAME}}` substitution and runner-side redaction already
  follow the Stagehand model for scheduled checks. An agent session must keep
  that property: the agent names a secret, the runner fills it, and the
  value is redacted from snapshots, traces and tool results before they
  reach the model.

### Agent-readable documentation

- `npx checkly skills` prints layered Markdown context that versions with
  the CLI; `checkly rules` is deprecated.
  https://www.checklyhq.com/docs/cli/checkly-skills/ .
  `npx playwright init-agents` writes planner, generator and healer
  definitions that must be regenerated on every upgrade.
  https://playwright.dev/docs/test-agents
- Checkly's MCP cannot author code; `prepare-local-check-authoring` hands the
  agent a runbook for the CLI instead.
  https://www.checklyhq.com/docs/ai/mcp-server/tools/
- ferricheck's MCP instructions are one paragraph. A `ferricheck skills`
  command printing the check schema, the ferridriver API surface (from
  `ferridriver ext types`), and the deploy format would let a coding agent
  write checks in a repository and `deploy` them, which is the workflow
  Checkly is converging on.

## Enterprise adoption

### Identity: SSO, SCIM and MFA

- Checkly: SAML SSO is Enterprise-only and set up through support; JIT on by
  default; "Currently, SCIM is not supported"; "there is no option to require
  SSO for account members"; signing in by SSO creates a second user until
  migrated. https://www.checklyhq.com/docs/admin/team-management/single-sign-on/
- Datadog: SAML with JIT and role mapping, "SAML Strict" with per-user
  exemptions; SCIM for Entra ID and Okta including IdP groups as Teams.
  https://docs.datadoghq.com/account_management/saml/ ,
  https://docs.datadoghq.com/account_management/scim/
- Grafana: SCIM only with SAML, `reject_non_provisioned_users`; Terraform
  resources for `sso_settings` and `scim_config`.
  https://grafana.com/docs/grafana/latest/setup-grafana/configure-access/configure-scim-provisioning/
- Better Stack: Okta SAML plus SCIM plus group-to-role mapping; generic SAML
  Enterprise-only. https://betterstack.com/docs/uptime/okta-sso/overview/ ,
  https://betterstack.com/pricing
- BrowserStack Enterprise: SAML, SCIM, IP allowlisting, US and EU residency,
  audit logs, custom roles. https://www.browserstack.com/enterprise
- Azure Playwright Workspaces: Entra ID is the default and cannot be
  disabled; access tokens are off by default; CI uses GitHub OIDC.
  https://learn.microsoft.com/en-us/azure/app-testing/playwright-workspaces/how-to-manage-access-tokens
- What ferricheck needs: OIDC first (Okta, Entra ID, Google Workspace all
  speak it, and the PKCE flow in `api/oauth.rs` is most of the code), then
  SAML; verified domains that route sign-in and allow "require SSO";
  group-to-role mapping; SCIM 2.0 Users and Groups that create, suspend and
  remove memberships and revoke sessions and the person's keys. MFA (TOTP
  and passkeys) for accounts that still use passwords.

### Access control and API keys

- Datadog has synthetics-specific permissions (`synthetics_write`,
  `synthetics_global_variable_write`, `synthetics_private_location_write`)
  and restricts individual tests by team, role or user.
  https://docs.datadoghq.com/account_management/rbac/permissions/ ,
  https://docs.datadoghq.com/account_management/rbac/granular_access/
- Checkly: built-in Owner, Admin, Read and Write, Read and Run, Read Only,
  plus beta custom roles (up to 50) from permission ids like `checks:run`,
  assignable to service API keys; you can only grant what you hold.
  https://www.checklyhq.com/docs/admin/team-management/custom-roles/
- Catchpoint: every role has a division-scoped twin; a credential can carry
  an access list so nobody can point a test at their own server to harvest
  it. https://docs.catchpoint.com/docs/user-roles ,
  https://docs.catchpoint.com/docs/library-credentials-access-control
- Grafana SM roles (Checks reader or writer, Probes reader or writer) cannot
  be scoped to individual checks.
  https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/user-and-team-management/
- What ferricheck needs:
  - The project as the unit of access, with membership and role per
    project.
  - A "run" permission between viewer and member. Checkly's Read and Run is
    what an on-call engineer or an agent needs.
  - Permissions on secrets, so a member cannot repoint a check that uses a
    production secret.
  - API keys that are either service accounts or tied to a person, with
    scopes and an optional project restriction.

### Audit

- Datadog Audit Trail: retention 3 to 90 days, archives to S3, GCS or Azure
  every 15 minutes, forwards to Splunk, Elasticsearch or HTTP (up to three
  destinations), and records MCP tool calls with the client.
  https://docs.datadoghq.com/account_management/audit_trail/ ,
  https://docs.datadoghq.com/account_management/audit_trail/forwarding_audit_events/
- Checkly's activity log records the channel of a change (UI, CLI, API,
  Terraform, Pulumi) and git metadata; retention up to 180 days on
  Enterprise; no SIEM export found.
  https://feedback.checklyhq.com/changelog/announcing-the-checkly-activity-log
- Better Stack's audit log is an HTTP log drain with a configurable auth
  header, at $250 a month. https://betterstack.com/docs/uptime/audit-logs/
- Datadog keeps test version history 30 days, 90 with Audit Trail.
  https://docs.datadoghq.com/synthetics/guide/version_history/ . ferricheck
  keeps `check_versions` indefinitely, which is better.
- What ferricheck needs:
  - More events: sign-in success and failure, SSO and SCIM changes, key
    creation and each key's use by day, manual and API runs, trials, AI
    calls, and MCP tool calls with the client's name.
  - An actor snapshot (name, email, key name) stored on the row rather than
    joined at read time, and the channel (web, API, CLI, MCP, deploy).
  - A retention setting and JSONL export over a time range.
  - A stream to S3 or an HTTP drain, delivered by the existing outbox
    pattern.

### Private locations

- Checkly's agent: `HTTPS_PROXY`, `JOB_CONCURRENCY` up to 10, health probes
  on `/-/readiness` and `/-/liveness`, two active keys per location for
  rotation, corporate CAs through the system store and
  `NODE_EXTRA_CA_CERTS`. A location with no agent for about 10 to 20 minutes
  is flagged and admins are emailed; checks queue 6 minutes then drop; a run
  on a failed agent is retried elsewhere after 300 seconds; a published
  sizing formula; KEDA autoscaling from a queued and in-flight gauge.
  https://www.checklyhq.com/docs/platform/private-locations/agent-configuration/ ,
  https://www.checklyhq.com/docs/platform/private-locations/scaling-redundancy/ ,
  https://www.checklyhq.com/docs/platform/private-locations/autoscaling/
- Datadog's private location: Docker, Helm, ECS, Windows; proxy settings for
  control traffic and for test traffic separately; IP and domain block
  lists; per-worker keys so test configs are encrypted to the location and
  Datadog keeps no copy of the private key; four health monitors created
  automatically (stopped reporting, under-provisioned, outdated image, slow
  polling). https://docs.datadoghq.com/synthetics/platform/private_locations/configuration/ ,
  https://docs.datadoghq.com/synthetics/platform/private_locations/monitoring/ ,
  https://docs.datadoghq.com/data_security/synthetics/
- Grafana's private probe agent is Apache-2.0 but only works against
  Grafana Cloud. https://github.com/grafana/synthetic-monitoring-agent .
  Elastic needs a Fleet-enrolled agent and an Enterprise licence for
  multi-agent locations.
  https://www.elastic.co/docs/solutions/observability/synthetics/monitor-resources-on-private-networks
- ferricheck's model is already right (outbound only, many runners per
  location, `SKIP LOCKED` claims). What blocks a real deployment inside a
  company network:
  - HTTP checks trust only the public web PKI and cannot present client
    certificates.
  - Proxy configuration is undocumented and untested.
  - The runner has no health endpoint for Kubernetes probes.
  - Nothing alerts when a location loses its runners or its queue backs up.
  - There is no queue-depth metric to autoscale on, and no warning for an
    outdated runner.

### Secrets backends

- Checkly's Vault, AWS Secrets Manager, Azure Key Vault and GCP integrations
  read the secret in CI at deploy time, then Checkly stores it, so rotating
  in the vault changes nothing until the next deploy. Its dynamic scrubbing
  redacts any `process.env.CHECKLY_SECRET_*` a script sets at run time.
  https://www.checklyhq.com/docs/platform/manage-secrets-at-scale/ ,
  https://www.checklyhq.com/docs/platform/dynamic-secret-scrubbing/
- Grafana Cloud fetches from AWS Secrets Manager at run time through a
  cross-account role, "only at the moment a check needs it", with every read
  in CloudTrail.
  https://grafana.com/whats-new/2026-09-14-secrets-management-is-generally-available-with-aws-secrets-manager-support/
- k6 has pluggable secret sources (`file`, `url`, `cloud`, extensions) and
  logs values as `***SECRET_REDACTED***`.
  https://grafana.com/docs/k6/latest/using-k6/secret-source/
- ferricheck's architecture suits run-time resolution better than Checkly's:
  a runner in a private location can read the customer's Vault with its own
  identity, so the secret never reaches the control plane at all. The
  control plane also needs envelope encryption with a key id so
  `FERRICHECK_SECRET_KEY` can rotate, optionally wrapped by a cloud KMS.

### Observability: OpenTelemetry and trace correlation

- Checkly injects W3C `traceparent` with `tracestate: checkly=true` into
  every request from API, browser and multistep checks, exports each result
  as a root span with check name, id, type, location and tags, and stitches
  backend spans to the run. Rocky uses those traces to classify a failure
  (for example `INFRASTRUCTURE_ERROR`, `DOWNSTREAM_DEPENDENCY`) and name the
  service. https://www.checklyhq.com/docs/resolve/traces/how-it-works/ ,
  https://www.checklyhq.com/blog/rocky-ai-opentelemetry-traces/
- Datadog injects `x-datadog-trace-id`, `x-datadog-parent-id: 0`,
  `x-datadog-origin: synthetics`, `x-datadog-sampling-priority: 1` and
  `traceparent`; browser tests only to allow-listed URLs; correlated traces
  kept 15 days. https://docs.datadoghq.com/synthetics/platform/apm/
- ferricheck sends a fixed `User-Agent` and nothing that identifies the run.
  The work:
  - Generate a trace id per run and send `traceparent` (optionally vendor
    headers too) from HTTP and multistep checks.
  - For browser checks, send it only to first-party hosts the check allows.
    ferridriver can add headers per request through routing.
  - Store the trace id on the run and offer a configurable "open trace"
    link template (Honeycomb, Grafana Tempo, Datadog, Sentry).
  - Export runs and steps as OTLP spans, and run metrics as OTLP metrics,
    to the customer's collector.
  - Export the control plane's own tracing over OTLP too.

### Incident integrations and webhooks

- Opsgenie ended sale on 2025-06-04 and ends support on 2027-04-05, when
  data not moved to Jira Service Management is deleted.
  https://www.atlassian.com/licensing/opsgenie . The integration to build is
  Jira Service Management alerts (`alias` dedupes, async 202, so a close can
  overtake its create).
  https://support.atlassian.com/jira-service-management-cloud/docs/what-is-alert-deduplication/
- Each target has its own dedup key: PagerDuty `dedup_key` (after resolve, a
  trigger with the same key opens a new alert,
  https://docs.pagerduty.com/developer/send-alert-event), incident.io
  `deduplication_key` with `firing` or `resolved`
  (https://docs.incident.io/alerts/deduplication), FireHydrant
  `idempotency_key` (https://docs.firehydrant.com/docs/alert-deduplication),
  ServiceNow Event Management `message_key`
  (https://www.servicenow.com/docs/r/LZHoJyH9VPKmhdIph_6gSw/kMKndx6D3TJqhtfqiA3CWw).
  ferricheck's incident id is the right key for all of them.
- Checkly's channels include PagerDuty, Opsgenie, FireHydrant, incident.io,
  Rootly, ilert, Splunk On-Call and StatusPage, but not ServiceNow or Jira.
  https://www.checklyhq.com/docs/communicate/alerts/channels/
- Webhook signing: Checkly signs only the body and sends an unsigned
  timestamp (https://www.checklyhq.com/docs/integrations/alerts/webhooks/);
  Datadog has no HMAC (https://docs.datadoghq.com/integrations/webhooks/).
  Standard Webhooks signs `msg_id.timestamp.payload` with `webhook-id`,
  `webhook-timestamp`, `webhook-signature`, allows several space-separated
  signatures for rotation, treats `webhook-id` as the idempotency key, and
  disables an endpoint on `410 Gone`.
  https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md .
  ferricheck's scheme is already Stripe-shaped and timestamped; adding a
  delivery id, the standard header names, dual secrets during rotation, and
  event types beyond incidents (run completed, batch settled, check changed)
  makes it usable for automation, not only alerting.
- Datadog keeps one delivery queue per destination so a Slack retry never
  blocks PagerDuty. https://docs.datadoghq.com/integrations/webhooks/
  ferricheck's outbox claims across all channels in one query; a
  per-channel delivery log with replay is what support teams ask for.

### Infrastructure as code, environments and change management

- Terraform providers: Checkly v1.30.0 with 29 resources
  (https://registry.terraform.io/providers/checkly/checkly/latest), Datadog
  (https://registry.terraform.io/providers/DataDog/datadog/latest), Grafana
  with `synthetic_monitoring_check`, `slo`, `scim_config`
  (https://registry.terraform.io/providers/grafana/grafana/latest), Better
  Stack, and Catchpoint (https://docs.catchpoint.com/docs/terraform-provider-200.md).
  Pulumi: `@checkly/pulumi`.
  https://www.checklyhq.com/docs/integrations/iac/pulumi/overview/
- Checkly has no environment resource: one CLI project per environment and
  `checkly test --env` for previews. `checkly deploy` has `--preview`,
  `--dry-run`, `--plan`; approval happens in pull request review.
  https://www.checklyhq.com/docs/concepts/environments/ ,
  https://www.checklyhq.com/docs/cli/checkly-deploy/
- No vendor found ships an in-product approval workflow for monitor changes.
  Enterprises express change management as "changes come from Git, through
  review". ferricheck can support that directly: a project setting that
  makes it read-only outside `deploy` (with an audited break-glass), and a
  deploy that records commit, branch and author in the audit log.
- A Terraform provider generated over the existing OpenAPI document is the
  conventional answer; the existing `deploy` TOML stays the native path.

### SLOs, retention, residency, rate limits and availability

- Grafana defines uptime as the share of time points where at least one
  probe passed, and reachability as the share of all executions that passed;
  three probes and four points can give 75% uptime and 50% reachability. It
  creates an SLO with error budget and burn rate from a check (experimental,
  2026-09-29).
  https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/analyze-results/uptime-and-reachability/ ,
  https://grafana.com/whats-new/2026-09-29-create-an-slo-from-a-synthetic-monitoring-check/
- Datadog SLOs on synthetic monitors drop paused windows from the
  calculation and warn that non-default alert conditions can flatter them.
  https://docs.datadoghq.com/service_management/service_level_objectives/monitor/
- Retention: Checkly raw data 7 to 180 days, aggregates up to 25 months
  (https://www.checklyhq.com/docs/platform/data-storage/); Datadog test
  results 15 months
  (https://docs.datadoghq.com/data_security/data_retention_periods/);
  Catchpoint raw 1 or 3 years, captures 30 days
  (https://docs.catchpoint.com/docs/data-retention). Enterprises usually ask
  for shorter, not longer: a per-org setting under the plan maximum for raw
  runs, artifacts and audit.
- Residency: Checkly stores everything in AWS eu-west-1
  (https://www.checklyhq.com/security/); Datadog has nine sites including
  EU1, UK1, AP1, AP2 and two FedRAMP sites
  (https://docs.datadoghq.com/getting_started/site/); Browserbase and
  BrowserStack offer US and EU. ferricheck's answer is a deployment per
  region (one control plane, one bucket) plus self-hosting; artifacts can
  already go to a customer bucket through `FERRICHECK_STORAGE`, which
  Browserbase only offers on Enterprise.
  https://docs.browserbase.com/account/enterprise/zero-data-retention
- Rate limits: Checkly documents 600 requests per 60 seconds
  (https://www.checklyhq.com/docs/api/); Datadog sends
  `X-RateLimit-Limit`, `-Period`, `-Remaining`, `-Reset`, `-Name`
  (https://docs.datadoghq.com/api/latest/rate-limits/); the IETF
  `RateLimit` and `RateLimit-Policy` headers are at draft 11
  (https://datatracker.ietf.org/doc/draft-ietf-httpapi-ratelimit-headers/).
  Catchpoint uses a daily quota sub-allocated per API consumer
  (https://docs.catchpoint.com/docs/enforcing-rest-api-limits). Agents make
  this urgent: a loop polling `get_job` has no back-pressure today.
- Availability: Checkly's 99.9% uptime SLA is Enterprise-only
  (https://www.checklyhq.com/pricing/). ferricheck's control plane is
  replica-safe apart from the MCP sessions above and the per-replica
  sign-in limiter; Postgres availability is the operator's. Runners keep
  their lease semantics if the control plane restarts. The remaining HA
  work is documentation and a tested failover path, not architecture.

### Compliance

- Checkly claims SOC 2 Type 2 only, with no trust portal or published DPA
  (https://www.checklyhq.com/security/). Datadog lists about twenty
  attestations including ISO 27001, HIPAA and FedRAMP High
  (https://trust.datadoghq.com/). Grafana has SOC 2 Type 2, ISO 27001 and a
  HIPAA BAA (https://grafana.com/security). Better Stack is SOC 2 Type 2 and
  not HIPAA (https://betterstack.com/security). Browserbase is SOC 2 Type II
  and HIPAA with a BAA
  (https://docs.browserbase.com/account/enterprise/security).
- Attestations are organisational, but auditors test controls the product
  must provide: SSO and MFA, access reviews (who has which role, which keys
  exist and when they were last used), complete and exportable audit logs,
  retention and deletion on request, encryption key rotation, and
  separation of production secrets. Each appears in the list below.

## Prioritized features

Ordered by combined value to the three audiences: trustworthy verdicts
first (every customer, every alert), then what lets agents and enterprises
in at all, then depth.

1. **Infrastructure errors are not target failures.** `error` runs from
   runner loss or job preparation are retried at once on another runner or
   location, do not count toward `failureThreshold`, open no incident and
   leave uptime alone; a check that cannot run (bad script) notifies the
   check's owner as a check problem; location health gets its own alert.
   Why: Checkly `hasErrors` versus `hasFailures`, Trunk infrastructure
   protection, Grafana omitting unattributed points, Datadog
   `fail-on-critical-errors: false`. Size M. Touches `ferricheck-core`
   (`RunStatus`, `is_failure`), `engine/record.rs`, `engine/scheduler.rs`,
   `check_stats_hourly`, runner `exec/mod.rs`, web run page.
2. **Retry from another location, keep every attempt, record flaky passes.**
   A `retryLocation` policy (same, other, any) with "other" as the default
   for multi-location checks; attempts shown together with the final
   verdict; a pass after a failure of the same `check_version` marked
   flaky; ferridriver `retries` passed through so in-script flakes surface
   too. Why: Checkly default `singleRetry` with `sameRegion: false` and
   Retry Insights; Playwright's `flaky` outcome. Size S to M. Touches
   `ferricheck-core/src/policy.rs`, `engine/record.rs:117`,
   `exec/browser.rs:70`, runs schema, web.
3. **Stateless, structured MCP.** `legacy_session_mode(false)`;
   `outputSchema` and `structuredContent` on every tool with compact
   defaults; API validation errors as `isError` results; `destructiveHint`
   and `idempotentHint` set; artifacts (screenshots, trace, HAR) as
   `resource_link`; `list_runs`, `get_stats`, draft and secret-name tools.
   Why: MCP 2026-07-28 removed sessions; SEP-1303; Checkly's compact
   results plus asset fetch; Datadog `max_tokens`. Size S to M. Touches
   `crates/ferricheck-server/src/mcp.rs`.
4. **Scoped tokens and OAuth for MCP and the API.** Permission scopes
   (`checks:read`, `checks:run`, `checks:write`, `incidents:write`,
   `deploy`, `secrets:write`), optional project restriction, tools hidden
   from `tools/list` without scope, an org switch that disables write tools
   for agents; OAuth 2.1 with PKCE, Protected Resource Metadata and CIMD
   clients. Why: Checkly's 15 scopes and filtered tool list, Datadog
   toolsets and MCP write switch, MCP authorization spec. Size L. Touches
   `auth.rs`, `api/keys.rs`, new OAuth server module, `mcp.rs`, migrations.
5. **Idempotency keys.** `Idempotency-Key` on `POST` for runs, batches,
   trials, checks, drafts and deploy, replaying the stored response for 24
   hours and rejecting a mismatched body. Why: Stripe semantics; agents and
   CI retry on timeout; no browser-agent vendor offers it. Size S to M.
   Touches `api/mod.rs` (a layer), a new table, CLI `trigger`.
6. **Confirmation for destructive and bulk changes.** Deletes, bulk
   operations and non-dry-run deploys return a plan and a short-lived
   confirmation token when called by an agent or with `confirm=required`;
   the CLI exits 2 with a JSON envelope. Why: Checkly's delete-check
   confirmation handle and agentic CLI. Size S to M. Touches `api/deploy.rs`,
   `api/checks.rs` bulk, `mcp.rs`, `crates/ferricheck/src`.
7. **Enterprise SSO and MFA.** Generic OIDC, then SAML; verified domains;
   "require SSO" with break-glass owners; JIT with default role and group
   mapping; TOTP and passkeys for password accounts. Why: Datadog SAML
   Strict, BrowserStack and Better Stack SSO; Checkly cannot enforce SSO.
   Size L. Touches `api/oauth.rs`, `api/auth.rs`, `identities`,
   `organizations`, web settings.
8. **Complete, exportable audit with retention.** Sign-in and SSO events,
   key use, runs, trials, AI calls, MCP tool calls with client name; actor
   snapshot and channel on each row; per-org retention; JSONL export; stream
   to S3 or an HTTP drain through the outbox. Why: Datadog Audit Trail
   archive and forwarding, Checkly channel tracking, Better Stack drain.
   Size M. Touches `api/audit.rs`, every audited handler, `engine/maintenance.rs`,
   `notify`.
9. **Trace correlation and OpenTelemetry export.** `traceparent` from HTTP,
   multistep and allow-listed browser requests; trace id stored on the run
   with a configurable trace link; OTLP export of runs, steps and metrics;
   OTLP for the control plane's own tracing. Why: Checkly Traces and Rocky,
   Datadog APM headers, MCP 2026-07-28 `traceparent` in `_meta`. Size M.
   Touches `exec/http.rs`, `exec/multistep.rs`, `exec/browser.rs`,
   ferridriver routing for per-host headers, a new exporter in the server.
10. **Run provenance.** Runner id, runner version, ferridriver version,
    browser name and build stored on every run and shown with it;
    comparisons and AI diagnosis only against like runs; outdated-runner
    warnings. Why: Datadog Compare Screenshots preconditions, Checkly
    runtime pinning, Datadog outdated-image monitor. Size S. Touches runs
    schema, `protocol.rs`, runner, `engine/record.rs`, web.
11. **Private locations for corporate networks.** Custom CA bundle and
    client certificates (mTLS) for HTTP, multistep, TCP and SSL checks and
    passed to ferridriver; documented and tested `HTTPS_PROXY` for control
    and target traffic; `/healthz` and `/readyz` on the runner; queue-depth
    and slot metrics; automatic alerts when a location has no runner, is
    saturated or runs an old version. Why: Checkly agent configuration and
    KEDA autoscaling, Datadog's four automatic monitors. Size M. Touches
    `exec/http.rs:610`, `ferricheck-runner/src/client.rs`, runner lib,
    `api/locations.rs`, scheduler.
12. **Project-scoped and custom roles.** Membership and role per project; a
    run permission between viewer and member; custom roles from permission
    ids; secrets that only certain roles may attach to a check. Why: Datadog
    granular access, Checkly custom roles and Read and Run, Catchpoint
    divisions and credential access lists. Size L. Touches `auth.rs`
    (`OrgAccess`), `memberships`, every handler's `require`, web.
13. **Flake rate, quarantine and tickets.** Per-check flake rate and
    failure rate over a window from attempts linked by `retry_of`; Flaky,
    New failure, Always failing tags; quarantine as a mute with a reason,
    owner and expiry; optional Jira or Linear ticket on flaky or broken.
    Why: BrowserStack smart tags, Cypress bands, Datadog flaky management,
    Trunk auto-ticketing. Size M. Touches `engine/record.rs`, `api/stats.rs`,
    a rollup, web checks table.
14. **Waitable long-running work.** MCP tasks for `test_check`,
    `trigger_checks`, drafts and diagnosis (both the 2025-11-25 and
    2026-07-28 shapes); outbound webhooks and an API-key event stream with a
    cursor for `run.completed`, `batch.settled`, `draft.updated`,
    `check.changed`; per-call time and token budgets with cost recorded on
    AI work. Why: MCP tasks, Browser Use events and `maxCostUsd`, Stagehand
    `maxSteps` and usage, Checkly Rocky async. Size M. Touches `mcp.rs`,
    `events.rs`, `api/events.rs`, `notify`, `ai.rs`.
15. **SCIM 2.0.** Users and Groups endpoints that create, suspend and remove
    memberships, map groups to org and project roles, revoke sessions and
    personal keys on deprovision. Why: Datadog, Grafana, BrowserStack,
    Better Stack; Checkly lacks it. Size M. Touches new `api/scim.rs`,
    `memberships`, `sessions`, `api_keys`.
16. **Secrets from the customer's vault, and key rotation.** Secret
    references resolved at run time from Vault, AWS Secrets Manager, Azure
    Key Vault or GCP Secret Manager, by the runner in private locations so
    values never reach the control plane; dynamic redaction of values a
    script fetches; envelope encryption with key ids and optional KMS
    wrapping for stored secrets. Why: Grafana run-time AWS SM, Checkly
    deploy-time only plus dynamic scrubbing, Steel per-credential KMS
    wrapping. Size L. Touches `crypto.rs`, `secrets`, `api/runner.rs`
    `build_job`, `ferricheck-runner/src/secrets.rs`, ferridriver `Redactor`.
17. **Incident integrations for the post-Opsgenie market.** Jira Service
    Management alerts, incident.io, ServiceNow Event Management, Jira issue
    creation, each mapping the incident id to its dedup key and sending
    resolve. Why: Opsgenie end of support 2027-04-05; Checkly has neither
    ServiceNow nor Jira. Size M. Touches `notify/channels.rs`,
    `ChannelKind`, web channel forms.
18. **Standard Webhooks and a delivery log.** `webhook-id`,
    `webhook-timestamp`, `webhook-signature` beside the current header; two
    secrets during rotation; event catalogue beyond incidents; per-delivery
    log with response code and replay; `410` disables the endpoint. Why:
    Standard Webhooks spec, Svix, Datadog per-destination queues. Size S to
    M. Touches `notify/channels.rs`, `notify/mod.rs`, `notifications`.
19. **Agent browser sessions on runners.** A `session` job kind holds a
    ferridriver browser on a chosen location, including private ones. It
    exposes `ferridriver-mcp` tools through ferricheck's MCP, with secrets
    filled by name and redacted from results. The screencast streams to a
    live view that is read-only or interactive by permission, and the agent
    can pause for a human. The session has time and idle budgets, records a
    trace, and saves the result as a draft check. Why: Browserbase, Kernel, Anchor and Browser
    Use sessions; Playwright MCP; Checkly retiring agentic checks in favour
    of code. Size L. Touches runner, `ferridriver-mcp`, `ferridriver-session`,
    screencast relay, `api/drafts.rs`, `mcp.rs`, web.
20. **Terraform provider.** Generated over the OpenAPI document for checks,
    projects, locations, channels, routes, maintenance, status pages,
    secrets (write-only) and keys; Pulumi through the Terraform bridge. Why:
    Checkly, Datadog, Grafana, Better Stack and Catchpoint all ship one.
    Size L. Touches a new repository, `web/src/api/openapi.json` as input,
    API stability guarantees.
21. **SLOs and SLA reports.** SLO objects over one or more checks with a
    target and window, time-point uptime as Grafana defines it, maintenance
    and `error` runs excluded, error budget and burn-rate alerts, monthly
    CSV and PDF reports per project or status page. Why: Grafana SLO from a
    check, Datadog monitor SLOs. Size M. Touches `check_stats_hourly`,
    `api/stats.rs`, `engine/digest.rs`, web.
22. **API rate limits and quotas.** Per-key and per-org budgets shared
    across replicas (Postgres or the existing LISTEN channel), `RateLimit`
    and `RateLimit-Policy` headers plus `Retry-After` on 429, cheaper limits
    for polling endpoints that point agents at tasks or events. Why: Datadog
    headers, Checkly 600 per minute, Catchpoint quotas, IETF draft. Size S
    to M. Touches `limiter.rs`, `api/mod.rs`.
23. **Git-only projects and environments.** A project setting that refuses
    edits outside `deploy` (with an audited override), commit and author on
    deploy audit entries, and environment overlays (base URL, variables,
    locations) so one declaration deploys to staging and production. Why:
    Checkly uses one project per environment and Git review as approval; no
    vendor ships in-product approvals. Size M. Touches `api/deploy.rs`,
    `api/checks.rs`, `crates/ferricheck/src/deploy.rs`, projects schema.
24. **Agent skills shipped with the CLI.** `ferricheck skills` prints
    layered Markdown (overview, write a check, investigate a failure, deploy)
    generated from the check schema and `ferridriver ext types`, versioned
    with the binary; `--output json` on every CLI command. Why: `checkly
    skills`, `playwright init-agents`, `playwright-cli install --skills`.
    Size S. Touches `crates/ferricheck/src`, docs generation.
25. **Per-org data controls.** Retention under the plan maximum for raw
    runs, artifacts and audit; capture off or failure-only per project for
    regulated data; deletion of a check's runs and artifacts on request;
    artifacts in a customer-owned bucket per org. Why: Browserbase zero data
    retention with bring-your-own storage, Checkly and Catchpoint retention
    tiers, auditors' deletion controls. Size M. Touches `plans.rs`,
    `engine/maintenance.rs`, `storage.rs`, capture policy.
