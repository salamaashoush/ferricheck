# ferricheck audit: UI, forms, features, automation

State at a19cd25 (main, clean). Read-only review. Paths are relative to the repository root.

## Context: what has already been done

`docs/design/audit.md` (pre design-system) and `docs/design/DESIGN.md` cover the
*visual* layer: page widths, headers, one DataTable, one toolbar, status
colours, skeletons, empty states, mobile overflow, contrast. That work landed:
routes now use `PageHeader`, `DataTable`, `Toolbar`, `EmptyState`,
`pendingComponent`, `InlineAlert`. `docs/design/run-detail.md` drove the run
page rebuild (latest commits a19cd25..cfcf889), which is the strongest page in
the app.

What has **not** been designed is the *authoring and control* layer: how you
write a check, what knobs exist, how you act on many things at once, and how
you automate. That is where the owner's complaint lands, and it is accurate.
The app is a well-styled viewer with thin, inconsistent editors.

---

## 1. Web app (`web/src`)

### 1.0 Cross-cutting

- **No code editor or syntax highlighting anywhere.** `web/package.json` has no
  CodeMirror, Monaco, Shiki, Prism or highlight.js. Every piece of code is a
  `<Textarea>` (input) or a bare `<pre>` (output):
  - `components/app/code-block.tsx:22-29`: `<pre>{code}</pre>`, no
    highlighting, no line numbers, no language prop.
  - `components/app/run/http.tsx:112-136`: JSON is `JSON.stringify(..., 2)`
    split into lines; no token colours, no folding, no tree.
  - `components/app/run/common.tsx:267-280` (SourceFrame) and
    `components/app/run/browser.tsx:408-410`: same, monochrome.
- **Two form systems.** `check-form.tsx` and `drafts/index.tsx` use TanStack
  Form via `components/app/form.tsx`; every other editor (alerts, secrets,
  API keys, locations, maintenance, status pages, settings general) is raw
  `useState` with no validation, no field errors, and a disabled button as the
  only feedback (e.g. `routes/_app/$org/maintenance.tsx:47-50`,
  `settings/alerts.tsx` `NewChannel`, `status-pages/$pageId.tsx:39-42`).
- **Almost no client-side validation.** `zod` is a dependency and is used for
  search params and the draft form only. The check form validates two things
  (`check-form.tsx:336-337`: name non-empty, at least one location). Every
  other error comes back from the server as one string in one banner at the
  bottom (`check-form.tsx:599-603`), e.g. "assertion 2: invalid JSONPath",
  never attached to the field that caused it.
- **No unsaved-changes guard** (`useBlocker`/`beforeunload` appear nowhere).
  Navigating away from a half-written browser script drops it silently.
- **No bulk anything.** `components/app/data-table.tsx` has no row selection;
  no list has checkboxes or a bulk action bar. Pausing, muting, tagging,
  moving project, deleting, acknowledging or resolving is one record at a time.
- **Keyboard:** Cmd+K (`command-menu.tsx:40`) only navigates (checks and pages,
  `command-menu.tsx:73-88`); no actions (run, pause, new check, ack). `/`
  focuses search in Toolbar. No Cmd+Enter to run a test, no Cmd+S to save, no
  j/k list navigation, Tab in the script textarea leaves the field.
- **API surface the UI never calls** (dead ends in the product, alive in the
  API): `PUT /maintenance/{id}` (cannot edit a window), `PATCH /projects/{id}`
  (cannot rename a project), `DELETE /status-pages/{id}`, `DELETE
  /notices/{id}`, channel `config`/`name` in `PATCH /channels/{id}` (UI only
  toggles `enabled`, `settings/alerts.tsx:343`), `customDomain` (passed through
  untouched, `status-pages/$pageId.tsx:48`), API key `expiresAt` (hard-coded
  `null`, `settings/api-keys.tsx:47`), `RunNow.locations` (run from one
  location), `POST /deploy` (no view of code-managed checks).

### 1.1 Check form (`components/app/check-form.tsx`) - the core problem

**Browser script** (`check-form.tsx:450-466`): a plain `<Textarea>` with
`font-mono text-xs min-h-80`. No highlighting, no line numbers, no
indentation/Tab handling, no bracket matching, no TypeScript or Playwright
autocompletion, no lint, no error gutter tied to the failing line of a test
run, no find/replace, no fullscreen, no diff against the saved version. The
help text says "Read secrets with `process.env.NAME`" but never lists which
secret names exist for this project. 256 KB script limit
(`ferricheck-core/src/check.rs:6`) in a textarea.

**HTTP request** (`HttpFields`, `check-form.tsx:626-847`):
- URL: one text input; secrets as `{{NAME}}` with no picker or autocomplete
  (`:651-659`). An unknown `{{NAME}}` is not rejected anywhere: the server only
  probes URL shape (`check.rs:274-276`) and the runner sends the literal
  `{{NAME}}` (`ferricheck-runner/src/secrets.rs:50-53`). A typo becomes a
  failing check, not a form error.
- No query-parameter editor, no auth helper (Basic, Bearer, OAuth client
  credentials), no content-type selector.
- Headers (`:662-710`): free-text name/value rows. No header-name
  autocomplete, no bulk paste ("Name: value" lines), no secret picker, no
  enable/disable per row, `key={index}`.
- Body (`:712-720`): `TextareaField rows={5}`, monospace, nothing else. No
  JSON/form/XML mode, no validation, no format button, no highlighting. Hidden
  for GET/HEAD but still submitted: `configOf` sends `body` whatever the
  method (`:152-155`), so a body typed under POST then switched to GET is
  saved and sent.
- Assertions (`:722-824`): a row of selects plus a free-text target.
  Comparisons are not filtered by source (status code "matches regex",
  response time "contains" are offered). No JSONPath helper or preview, no
  "add assertion from response" after a test run, no numeric validation of
  numeric targets, no `>=`/`<=`, no JSON-schema or type assertions, no "header
  absent". Server-side errors come back as "assertion N: ..." in the bottom
  banner.
- Follow redirects / verify TLS switches only. No max redirects, HTTP version,
  IP family, proxy, client certificate (mTLS), DNS override.

**Silent data loss on edit: capture policy.** `BrowserConfig.capture` and
`PerformanceConfig.capture` exist in core (`check.rs:84-85`, `:163-164`) and
drive trace/video retention, but the form model has no `capture`
(`check-form.tsx:49-50`), `fromCheck` drops it (`:129-136`), and `configOf`
sends `{ script, browser }` (`:159-162`). Opening and saving any browser or
performance check in the UI resets a policy set by API, MCP or `deploy` to the
default (trace on failure, no video). The UI also has no way to turn video on.

**Schedule and alerting** (`:496-598`):
- Interval is a 10-item preset select (`:188-199`); no custom interval, no
  cron, no active hours.
- Retries 0-3 (`:573-577`) with no delay/backoff and no "retry from another
  location".
- No incident quorum ("fail only if N of M locations fail"): any one location
  opens an incident.
- Tags are a comma string (`:589-591`); no autocomplete from existing tags,
  no chips.
- No per-check alert routing, description/runbook link, owner, or
  maintenance link; routing lives on a different settings page.
- Locations are a checkbox grid (`:505-535`) showing "offline" but not
  blocking a check with only offline locations.

**"Try it" test run exists but is fragile** (`TestRun`, `:230-303`):
- Polls every 1 s until `status === "done"` (`:239`, `:263`). Unrunnable jobs
  are marked `cancelled` (`crates/ferricheck-server/src/api/runner.rs:204`),
  so the button stays "Running" and polling never stops, while the error
  report renders below it.
- A trial queued at a location with no live runner waits forever: the reaper
  only cancels stale `kind = 'run'` jobs
  (`crates/ferricheck-server/src/engine/scheduler.rs:197-203`), so the UI says
  "Waiting for a runner in this location..." indefinitely, with no cancel and
  no timeout. The location select does not mark offline locations.
- One location per trial; no "run from all selected locations".
- Results use `RunResult` (`components/app/run-result.tsx:112-137`): status,
  error, timings, assertions, test titles and a truncated body preview. None of
  the run page's evidence (steps, frames, network waterfall, trace viewer,
  console) is shown, so debugging a browser script means saving it and waiting
  for a scheduled run.
- Result is not marked stale after the form changes; nothing links a failing
  test line back into the editor.
- Below `xl` (1280 px) the panel drops under the whole form, after
  "Schedule and alerting", so on a laptop the test result is off screen.
- Heartbeat has no test path (send a ping from the form).

**Other:** kind radio cards and per-kind state are fine; the kind is locked on
edit (`lockKind`). No "Duplicate check", "Export as TOML/JSON", "Copy as
curl" anywhere.

### 1.2 Routes

**Checks list** (`routes/_app/$org/checks/index.tsx`)
- Loads every check in one request and filters/sorts client-side
  (`:57-66`); the API has no pagination (`api/checks.rs:210-218`).
- Filters: search (name/tag substring), status, kind, project, one tag.
  Missing: location, muted, has open incident, multiple tags, saved views.
  "Pending" is in the schema (`:17`) but not in the segmented control
  (`:151-159`).
- No selection or bulk actions (pause, resume, mute, tag, move, delete, run).
- No import/export entry point; "Write with AI" is the only alternative to
  the form.

**New check** (`checks/new.tsx`): picks first online location (`:35-36`);
draft prefill sets name to the first 80 characters of the goal (`:40`).
No templates (common API health, login flow, sitemap crawl), no paste-a-curl,
no import from OpenAPI or HAR.

**Edit check** (`checks/$checkId/edit.tsx`)
- Shows `Version N` (`:42`) but does not send it; `PUT` has no optimistic
  concurrency (`api/checks.rs:661-689`), so concurrent edits overwrite each
  other silently.
- AI repair replaces the script in the textarea (`:39`) with only an info
  banner; no diff between saved and repaired script.
- Checks managed by `ferricheck deploy` carry a `key`
  (`api/checks.rs:575`) that the `Check` response does not expose, so the UI
  cannot warn that an edit will be overwritten by the next deploy.

**Check detail** (`checks/$checkId/index.tsx`)
- Definition panel (`:57-134`) shows HTTP method, URL and assertions only:
  headers, body, redirects, TLS, retries, thresholds, capture policy are
  invisible. Assertions render as raw enum text (`:80-82`, "status code less
  than 400"). Browser script is a plain `CodeBlock` (`:104`).
- "Run now" (`:198-202`) toasts "Queued N runs" and leaves you there; no inline
  progress or link to the resulting run(s); no per-location run.
- Pause/resume is a full `PUT` of the whole check rebuilt client-side
  (`components/app/check-actions.tsx:39-55`, `:63-72`): a whole-object write
  for a one-bit change, so it races with a concurrent edit (last write wins)
  and bumps the version. It sends `check.config` as-is, so unlike the form it
  keeps `capture`.
- Mute presets only (1 h, 4 h, 1 day, 1 week; `check-actions.tsx:31-36`); no
  custom until, no reason.
- No definition history or diff between versions (audit records only
  `{name, enabled}` on update, `api/checks.rs:671-679`).

**Runs** (`runs/index.tsx`): filter is Failures/All only (`:13`, `:29-39`).
The API also takes `location` but the UI does not offer it; no check, kind,
trigger, or time-range filter; no search by error text; no export.

**Run detail** (`runs/$runId.tsx`): the best page. Gaps: no "Run again",
no "Use this response to add an assertion", response body is a truncated
`bodyPreview` with no download of the full body, no highlighting; JSONPath
highlight only matches a top-level key by string prefix
(`components/app/run/http.tsx:122,129`) and only for the first `json_body`
assertion (`:149`); assertion table row key `${source}${property}`
(`http.tsx:93`) collides for two assertions on the same source.

**Incidents list** (`incidents/index.tsx`): Open/Resolved/All only
(`:72-83`); no check, project, tag or date filter, no search, no bulk
acknowledge/resolve, no row actions.

**Incident detail** (`incidents/$incidentId.tsx`): Resolve has no
confirmation or resolution note (`:99`); comments are a plain textarea with
no markdown, edit or delete (`:149-158`); no assignee, severity, postmortem,
linked status-page notice, or "notify again".

**AI drafts** (`drafts/index.tsx`, `drafts/$draftId.tsx`)
- Failed draft is a dead end: "Save as check" only when `ready`
  (`$draftId.tsx:61`); no retry, no "refine with feedback", no "take the last
  script and fix it myself".
- No way to give the model credentials/secret names for a login journey, or
  extra context (test account, steps).
- Script is a plain `CodeBlock` (`$draftId.tsx:79`); failed attempts show
  only error text, not the trace.

**Alerts** (`settings/alerts.tsx`): create channel and route in dialogs with
no validation; cannot edit a channel's URL/recipients or a route at all; route
scope is one select listing every project and every check (unusable at a few
hundred checks); events limited to opened/acknowledged/resolved (no degraded,
no reminder/re-notify); no escalation, schedules, quiet hours, or payload
template for webhooks.

**Maintenance** (`maintenance.tsx`): one-off windows only (no recurrence);
scope is a checkbox list of every check (`:197-213`) with no search, tag or
project scope; datetime in browser-local time with no timezone shown; cannot
edit a window (API supports it).

**Secrets** (`settings/secrets.tsx`): org or one project scope only; no
environments; no "used by" list; no rotate-and-test.

**API keys** (`settings/api-keys.tsx`): role only (`:36`, `:109`), never
expires (`:47`), no project scope, no read-only-by-resource scopes.

**Locations** (`settings/locations.tsx`): fine for setup; no runner health
history, version, or capacity.

**Status pages** (`status-pages/*.tsx`): cannot delete a page or a notice,
cannot set custom domain, no component groups, no branding, no subscriber
notifications; notice body is a plain textarea with no preview.

**Audit** (`settings/audit.tsx:39`): details are `JSON.stringify(e.data)`
truncated in one cell, no expand, no filter by actor or action.

**Overview, account, members, usage, admin, onboarding, auth, public status
page**: consistent after the design-system pass; no notable functional gaps
beyond the cross-cutting ones above.

---

## 2. API surface (`crates/ferricheck-server/src/api`)

### 2.1 Endpoints

Auth and account
- `POST /api/v1/auth/signup`, `/login`, `/logout`, `/forgot-password`,
  `/reset-password`, `/verify-email`; `GET /auth/providers`;
  `GET /auth/oauth/{provider}/start`, `/callback`: session auth and OAuth.
- `GET|PATCH /api/v1/me`, `POST /me/password`, `POST /me/resend-verification`,
  `GET /me/sessions`, `DELETE /me/sessions/{id}`: profile and sessions.
- `GET /api/v1/whoami`: resolve an API key to its org.
- `POST /api/v1/invitations/accept`.

Organizations, members, projects
- `GET|POST /orgs`, `GET|PATCH|DELETE /orgs/{org}`.
- `GET /orgs/{org}/members`, `PATCH|DELETE /members/{user}`.
- `GET|POST /orgs/{org}/invitations`, `DELETE /invitations/{id}`.
- `GET|POST /orgs/{org}/projects`, `PATCH|DELETE /projects/{id}`.

Checks
- `GET /orgs/{org}/checks?project,kind,status,tag,q`: all checks, no paging.
- `POST /orgs/{org}/checks`, `GET|PUT|DELETE /checks/{id}`.
- `POST /checks/test`: run an unsaved definition once at one location.
- `POST /checks/{id}/run`: queue a manual run (optionally some locations).
- `POST /checks/{id}/mute`: mute until a time.
- `GET /checks/{id}/runs?before,limit,status,location`,
  `GET /checks/{id}/stats?window`, `GET /checks/{id}/vitals?window`.
- `GET /orgs/{org}/jobs/{id}`: poll a trial/run job.
- `POST /orgs/{org}/deploy`: monitoring-as-code sync by key (dry run, prune).

Runs
- `GET /orgs/{org}/runs?before,limit,status,location`, `GET /runs/{id}`,
  `GET /runs/{id}/context`, `GET /runs/{id}/network`,
  `GET /runs/{id}/artifacts/{name}` (ranged),
  `GET /runs/{id}/artifacts/{name}/entries/{entry}`,
  `POST /runs/{id}/diagnose` (AI, cached).

Incidents
- `GET /orgs/{org}/incidents?before,limit,status,check`, `GET /incidents/{id}`,
  `POST /incidents/{id}/acknowledge`, `/resolve`, `/comments`.

Alerting
- `GET|POST /orgs/{org}/channels`, `PATCH|DELETE /channels/{id}`,
  `POST /channels/{id}/test`.
- `GET|POST /orgs/{org}/alert-routes`, `DELETE /alert-routes/{id}` (no update).
- `GET /orgs/{org}/notifications`: delivery log.

Maintenance, secrets, locations, keys
- `GET|POST /orgs/{org}/maintenance`, `PUT|DELETE /maintenance/{id}`.
- `GET|POST /orgs/{org}/secrets`, `PUT|DELETE /secrets/{id}`.
- `GET|POST /orgs/{org}/locations`, `DELETE /locations/{id}`,
  `GET|POST /locations/{id}/runners`, `DELETE /orgs/{org}/runners/{id}`.
- `GET|POST /orgs/{org}/api-keys`, `DELETE /api-keys/{id}`.

Status pages
- `GET|POST /orgs/{org}/status-pages`, `GET|PUT|DELETE /status-pages/{id}`,
  `PUT /status-pages/{id}/components`, `GET|POST /status-pages/{id}/notices`,
  `PUT|DELETE /orgs/{org}/notices/{id}`, `GET /public/status/{slug}`.

Other
- `GET /orgs/{org}/overview`, `GET /orgs/{org}/usage`, `GET /orgs/{org}/audit`.
- `GET /orgs/{org}/drafts`, `POST /drafts`, `GET /drafts/{id}`: AI author.
- `POST /orgs/{org}/billing/checkout`, `/portal`; `POST /billing/webhook`.
- `GET /admin/organizations`, `PUT /admin/organizations/{id}/plan`.
- Non-OpenAPI: `GET /orgs/{org}/events` (SSE), `ANY /ping/{token}` and
  `/ping/{token}/fail`, `POST /runner/v1/claim` (+ result/upload),
  `/trace/*`, `/healthz`, `/readyz`, `/metrics`, `/mcp`, `/api/docs`,
  `/api/openapi.json`.

### 2.2 Gaps against a mature monitoring platform

Control and bulk
- No `PATCH` on checks: pause, rename, retag, move all need a full `PUT`.
- No bulk endpoints (pause/resume/mute/delete/tag/run by ids, tag or project).
- No optimistic concurrency (`version` returned, never checked on `PUT`).
- No pagination or sort on `GET /checks`; status filter applied in Rust after
  fetching all rows (`api/checks.rs:150-152`).
- No check duplication, no definition history (`GET /checks/{id}/versions`),
  no audit diff.
- `Check` response omits the deploy `key`, so clients cannot tell
  code-managed checks from hand-made ones.

Automation and CI
- No "run a set and wait": e.g. `POST /runs/batch {tag|project|checks,
  wait: true}` returning pass/fail, for post-deploy smoke tests from CI.
- No inbound deploy webhooks/annotations (mark a deploy, correlate failures).
- No export (`GET /projects/{slug}/declaration` in deploy shape); `deploy` is
  write-only, so adopting monitoring-as-code means hand-writing TOML for
  existing checks.
- `deploy` covers checks only: not channels, routes, maintenance, status
  pages, secrets (names), locations.
- No job cancel; trial jobs at offline locations never expire.

Configuration
- No environments or variable scoping beyond org/project secrets; no
  non-secret variables; no per-location overrides.
- No check groups beyond project + flat tags; no group-level defaults
  (locations, interval, alerting) inherited by members.
- No dependencies (suppress child alerts when a parent is down).

Alerting and incidents
- Routes cannot be updated; no tag-based routing; events only
  opened/acknowledged/resolved.
- No escalation policies, on-call schedules, reminders, or re-notify after N
  minutes; no incident severity, assignee, postmortem; no manual incident
  creation; no incident API for a status-page link.
- No status-page subscribers (email/webhook/RSS).

Reporting
- No SLA/SLO objects or reports (monthly uptime per check/group, error budget,
  CSV/PDF export); stats are per check and per window only.
- Runs filter lacks time range, trigger, kind, check list, error text.

Auth
- API keys: role-only (owner/admin/member/viewer), org-wide; no project or
  resource scopes, no UI for expiry.

---

## 3. Check types and executors

### 3.1 What exists (`crates/ferricheck-core/src/check.rs`)

- `http` (`HttpConfig`, `:30-45`): method (7 verbs), URL, headers, optional
  body, follow redirects (max 10, fixed, `exec/http.rs:30`), verify TLS,
  assertions on status, response time, header, body text, JSONPath, cert
  expiry days with 9 comparisons (`assertion.rs:7-29`). Custom hyper client
  with per-phase timings, HTTP/2, redirect chain, TLS details, private-address
  policy.
- `tcp` (`:50-53`): host, port; connect only (`exec/tcp.rs:20`).
- `browser` (`:79-86`): script, browser (chromium/firefox/webkit), capture
  policy (trace, video).
- `performance` (`:155-165`): URL, device desktop/mobile, budgets on LCP, FCP,
  CLS, TTFB, load, requests, transfer bytes; capture (trace only).
- `heartbeat` (`:183-187`): period 30 s to 31 days, grace.

Common: interval, timeout (1-300 s), retries (0-3, immediate, same location,
`engine/record.rs:104-118`), `degradedMs`, failure/recovery thresholds, tags,
locations, enabled, mute.

### 3.2 Missing

Check types
- DNS (record type, expected values, resolver, DNSSEC).
- ICMP ping / traceroute.
- SSL/TLS-only check (expiry, chain, hostname, protocol/cipher policy) without
  an HTTP request; today it is an assertion on an HTTP check.
- Multistep API check: ordered requests with variable extraction from one
  response into the next (auth token then call), per-step assertions. The
  closest workaround is a browser script using `request` fixtures.
- TCP with TLS, send/expect payloads (SMTP, Redis, custom protocols); UDP.
- gRPC (health protocol, unary call with assertions), WebSocket
  (connect, send, expect), GraphQL convenience.
- Domain/WHOIS expiry, keyword/content-change (visual or text diff).
- Generic script check (ferridriver `run` without a browser) for arbitrary
  logic.

Knobs
- Retry delay/backoff, retry from a different location.
- Run strategy: all locations in parallel at each tick (only mode today) vs
  round-robin or random single location per interval; jitter; cron schedules;
  active hours.
- Location quorum for incidents (N of M).
- Degraded thresholds beyond one latency number (e.g. per-assertion "warn"
  level, Web Vitals warn vs fail).
- HTTP: query params as data, auth helpers, client certs, proxy, IP family,
  HTTP version pinning, max redirects, DNS override/resolve-to, cookies,
  multipart, compressed body handling.
- Assertion comparisons: `>=`, `<=`, in-set, JSON schema, type checks,
  header absent, response size.
- Performance: no network or CPU throttling profile, no custom viewport, no
  cookies/headers/secrets (runs with `Secrets::default()`,
  `exec/perf.rs:82`), no pre-navigation script, so authenticated pages cannot
  be measured; single run per check (no median of N).

---

## 4. MCP server and AI

### 4.1 MCP (`crates/ferricheck-server/src/mcp.rs`)

Forwards to the HTTP API in-process with the caller's bearer key. Ten tools
(`:159-344`): `list_checks`, `get_check`, `run_check`, `get_run`,
`diagnose_run`, `list_incidents`, `get_incident`, `acknowledge_incident`,
`create_check`, `deploy`.

Gaps
- An agent cannot complete the basic loop: `create_check` needs `projectId`
  and location UUIDs, but there is no `list_projects` or `list_locations`
  tool. `run_check` returns job ids but there is no `get_job` to poll them.
- No `test_check` (the `/checks/test` trial): the single most useful tool for
  an agent writing or fixing a check.
- No `update_check`, `delete_check`, `pause`/`resume`, `mute`,
  `resolve_incident`, `comment_incident`, `list_runs`, `get_stats`,
  `create_draft`/`get_draft`, maintenance, status-page notices, secret names.
- `create_check` and `deploy` take opaque `Value` (`CreateCheck.check`,
  `Deploy.checks`) and tell the agent to read `/api/docs`, which it cannot
  fetch through MCP. Embed the `CheckInput`/`DeployCheck` JSON schemas
  (utoipa already has them) or expose them as resources.
- No MCP resources (check definitions, scripts, runs as readable resources)
  or prompts (e.g. "triage open incidents").

### 4.2 AI (`crates/ferricheck-server/src/ai.rs`)

Two capabilities: `write_check` (`:120`) and `diagnose` (`:155`).

- Draft authoring sees only the **start page's** accessibility snapshot
  (`:128`). A multi-page journey is written blind past the first page and
  fixed only through up to 3 failure-feedback loops
  (`api/drafts.rs:28`). No agentic exploration (navigate, snapshot, act) and
  no snapshot of the page where the script failed.
- No secret names are passed, so login journeys cannot reference the right
  `process.env.*` variables.
- Only browser checks are generated; nothing for HTTP checks from an OpenAPI
  spec, a curl command, or a HAR.
- `diagnose` gets the run JSON only: no screenshot or failure frame
  (multimodal input would materially help check-drift calls), no diff against
  the last passing trace beyond what `last_pass` JSON carries.
- `max_tokens: 4096` for both (`:141`, `:169`): a repaired script for a long
  check can be truncated; no stop-reason check.
- No conversational refinement ("also assert the cart total"), no
  "explain this check", no incident summary written by the model (the
  incident `cause` is copied from data, not summarised).

---

## 5. How the runner invokes ferridriver

`crates/ferricheck-runner/src/exec/browser.rs`

- Child process `ferridriver test --no-inherit -c ferridriver.toml --reporter
  json --headless` (`:174-182`) with a cleared environment plus `PATH`,
  `HOME`, `TMPDIR`, `LANG`, `XDG_CACHE_HOME`, `PLAYWRIGHT_BROWSERS_PATH`,
  `DISPLAY` and the job's secrets (`:92-120`).
- Generated config (`config_toml`, `:49-91`): one file `check.test.ts`,
  `trace = "on"`, `screenshot = "off"`, `timeout`, `workers = 1`,
  `retries = 0`, `[test.browser] headless, browser = chromium|firefox|webkit`,
  optional `[test.video] 1280x720`, scripting permissions (read `.`, write
  `./out`, net on), `allowEnv` and `[secrets] env` set to the secret names.

What ferridriver supports but ferricheck never passes
([`crates/ferridriver-config/src/test.rs`](https://github.com/salamaashoush/ferridriver/blob/main/crates/ferridriver-config/src/test.rs),
`ContextConfig`): `device` presets, `viewport`, `screen`,
`deviceScaleFactor`, `isMobile`, `hasTouch`, `locale`, `timezoneId`,
`geolocation`, `permissions`, `colorScheme`, `reducedMotion`, `userAgent`,
`extraHTTPHeaders`, `httpCredentials`, `ignoreHTTPSErrors`, `proxy`,
`storageState`, `offline`, `javaScriptEnabled`, `bypassCSP`, `baseURL`,
`actionTimeout`, `navigationTimeout`, `serviceWorkers`, `testIdAttribute`;
plus snapshot assertions (`toHaveScreenshot`, `toMatchAriaSnapshot`) whose
baselines would need storage.

Consequences
- Every browser check runs at the default viewport, en-US, runner timezone,
  no geolocation, no device emulation, no throttling.
- No shared login: no `storageState` or setup project, so each check logs in
  from scratch; no shared helper modules (the script dir holds one file).
- No per-check `baseURL`, so the same script cannot target staging and prod.
- No visual regression, although ferridriver has the assertion.
- Performance (`exec/perf.rs:25-38`) hard-codes two device profiles in an
  inline script and passes no secrets.

---

## 6. Priorities

1. **Code editor component** (CodeMirror 6 is the pragmatic choice: small,
   SSR-safe, TS/JSON/HTTP modes, lint gutter) used for the browser script,
   HTTP body, and as a read-only highlighter in `CodeBlock`, run SourceFrame,
   JSON bodies and draft scripts. Feed it secret names and the ferridriver
   type declarations (`ferridriver ext types`, already used for `web/e2e`)
   for completion.
2. **Fix the check form's correctness bugs**: capture policy dropped on save,
   body sent with GET, trial polling stuck on `cancelled`, trials queued
   forever at offline locations, unknown `{{SECRET}}` accepted, version not
   checked.
3. **Make "Try it" the authoring loop**: show the full run evidence (steps,
   frames, network, trace) for trials, run from all selected locations,
   cancel, stale marker, jump from failing line to editor, "add assertion
   from this response".
4. **Bulk and control**: row selection in DataTable, bulk pause/mute/tag/
   delete/run, `PATCH /checks/{id}`, bulk endpoints, Cmd+K actions, duplicate.
5. **Automation**: export to deploy TOML, `ferricheck test` and
   `ferricheck run --tag X --wait` for CI, run-batch endpoint, deploy
   annotations, deploy for channels/maintenance/status pages, MCP parity
   (`test_check`, `list_projects`, `list_locations`, `get_job`,
   `update_check`, pause/mute/resolve, embedded schemas).
6. **Browser knobs**: device, viewport, locale, timezone, geolocation,
   headers, storage state/setup step, baseURL per environment, video toggle,
   all already supported by ferridriver config.
7. **New check types**: multistep API, DNS, SSL-only, ICMP, TCP/TLS
   send-expect, gRPC, WebSocket; run strategy, retry delay, location quorum.
8. **Alerting depth**: editable channels/routes, tag routing, reminders,
   escalation, severity/assignee; SLA reports.
