# Synthetic monitoring competitor research (2026-10-21)

Scope: what ferricheck (HTTP/TCP/browser/heartbeat checks, incidents, alerting,
status pages, AI-drafted browser tests, per-location runners incl. private) can
learn from competitors. Sources are vendor docs fetched on 2026-10-21 unless
noted. Where a fact comes from a third party or from older material it is
flagged.

Contents:

1. Checkly
2. Datadog Synthetic Monitoring
3. Catchpoint
4. Grafana Cloud Synthetic Monitoring
5. Better Stack Uptime
6. New Relic Synthetics
7. Elastic Synthetics
8. Pingdom (SolarWinds)
9. Uptime Kuma
10. Site24x7
11. Cross-vendor: table stakes vs differentiators
12. Authoring/editor and UI patterns worth copying
13. Gaps relative to ferricheck today

---

## 1. Checkly

Positioning: developer-first, Playwright-native, monitoring-as-code first.
Docs are Mintlify with `.md` endpoints and `llms.txt`
(https://www.checklyhq.com/docs/llms.txt), plus an MCP server and a
`checkly skills` CLI command that prints project context for AI agents.

### 1.1 Check types and knobs

Two families, priced differently ("uptime monitors" vs "synthetic checks"):

- Uptime monitors: URL (GET only), TCP, DNS, ICMP, Traceroute, gRPC, SSL,
  Heartbeat.
- Synthetic checks: API check (single request + setup/teardown scripts),
  Multistep check (Playwright `request` API across steps, WebSockets, file
  system), Browser check (single Playwright spec), Playwright Check Suite (run
  an existing Playwright project, select by `pwProjects`, `pwTags` or a raw
  `npx playwright test ...` command; 30 min max per run).

Common knobs (URL monitor config page is representative):

- Frequency 10 s to 24 h.
- Scheduling strategy: Round-robin (one location per run, rotating; retry from
  random or same location) or Parallel (every location every run; retries
  always from the same location). Some monitor types are round-robin only.
- Response time limits: "Degraded after" and "Failed after" (ms). Degraded is a
  first-class third state that does not hurt success ratio and has its own alert
  toggle per channel. Browser/multistep checks mark degraded from code via
  `markCheckAsDegraded()` + Playwright soft assertions
  (`@checkly/playwright-helpers`).
- Retries: None / Single / Fixed / Linear / Exponential, max retries, max total
  retry duration, "always retry from same location" checkbox, and "network
  retries" (API/URL only: retry only on ECONNRESET, ENOTFOUND, ETIMEDOUT,
  EAI_AGAIN, ECONNREFUSED; never on a status code or failed assertion).
  Retried attempts are kept and shown under one result with a dropdown.
- Assertions (API/URL/TCP/DNS): source + optional property + comparison +
  target, evaluated top to bottom. Sources: status, JSON body (JSONPath, RFC
  9535 + `.length`), text body (regex with capture group), headers (name +
  optional regex), response time. Comparisons not applicable to a source are
  disabled in the UI.
- API check request: method, IP family, skip SSL, follow redirects, "this
  request should fail" (invert 4xx/5xx), body type selector (JSON, GraphQL,
  form, raw) that sets Content-Type, headers with typeahead and a lock icon to
  encrypt a value, query params, basic auth, client certs. Import from cURL and
  from Swagger/OpenAPI. Built-in template helpers: `{{GROUP_BASE_URL}}`,
  `{{$UUID}}`, `{{$RANDOM_NUMBER}}`, `{{moment "2 days ago" "YYYY-MM-DD"}}`;
  double braces URI-encode, triple braces do not.
- Runtime variables exposed to scripts: CHECK_ID, CHECK_NAME, CHECK_RESULT_ID,
  CHECK_RUN_ID, CHECK_TYPE, REGION, PUBLIC_IP_V4/V6, RUNTIME_VERSION,
  CHECKLY_TRACE_ID / TRACEPARENT / TRACESTATE (when tracing is on).
- Heartbeat: ping URL (GET/POST), period + grace, timer resets on each ping and
  on alert, "Ping now" manual ping, result states EARLY / RECEIVED / GRACE /
  LATE / FAILING, source derived from origin/referer headers.
- Description field (markdown, 500 chars) is explicitly fed to the AI for root
  cause analysis.

Sources: https://www.checklyhq.com/docs/concepts/scheduling/ ,
https://www.checklyhq.com/docs/communicate/alerts/retries/ ,
https://www.checklyhq.com/docs/detect/assertions/ ,
https://www.checklyhq.com/docs/detect/uptime-monitoring/url-monitors/configuration/ ,
https://www.checklyhq.com/docs/detect/synthetic-monitoring/api-checks/configuration/ ,
https://www.checklyhq.com/docs/detect/synthetic-monitoring/browser-checks/degraded/ ,
https://www.checklyhq.com/docs/detect/uptime-monitoring/heartbeat-monitors/overview/ ,
https://www.checklyhq.com/docs/detect/synthetic-monitoring/playwright-checks/overview/

### 1.2 Authoring UX

- Web IDE built on Monaco (moved off CodeMirror). Reason given in their
  engineering blog: the old page put locations/alerts under the editor and
  forced scrolling; the redesign keeps only editor + run summary/results +
  collapsible logs visible and moves all other settings into a drawer opened
  from a "Settings" button top-right. They added TypeScript types/autocomplete
  for Playwright and custom Handlebars completion/hover for templated fields.
  (https://www.checklyhq.com/blog/customizing-monaco/)
- "Test Check" / "Run request" runs on production infrastructure from the
  editor before saving; "Save and Activate" afterwards.
- Templates: create a browser check from a template gallery.
- Recorder: no first-party recorder promoted any more; they push Playwright
  codegen and AI.
- AI Assistant (Rocky AI): describe a site/journey, it proposes a monitoring
  plan, tests candidate Browser/Multistep/API checks in recorded Test Sessions,
  user approves which to create. Every generated check stores an "intent"
  (goal, required outcomes, guardrails). Conversations are resumable.
  (https://www.checklyhq.com/docs/ai/ai-assistant/)
- Automatic check repair: when a browser/multistep check fails due to a check
  issue (not an app issue) and a valid intent exists, Rocky proposes a script
  fix, tests it in the first public location, saves it (or opens a GitHub PR
  for code-managed checks), keeps repair history and a "restore script saved
  before this repair". "Initialize from saved check" derives an intent from an
  existing script. (https://www.checklyhq.com/docs/resolve/automatic-check-repair/)
- BYO model for enterprise; default model GPT-5.1; secrets scrubbed before
  sending to the provider (https://www.checklyhq.com/docs/ai/rocky-ai/).

### 1.3 Automation and control

- Checkly CLI + constructs (TypeScript): `checkly test` (run checks as E2E
  tests, `--record`, `--retries`, `--reporter=ci`), `checkly deploy`,
  `checkly trigger` (run deployed checks by tag), `checkly pw-test`,
  `checkly import` (UI to code), `checkly rca`, `checkly incidents` (status page
  incidents), `checkly env`, `checkly assets` (download traces/videos),
  `checkly destroy`. Constructs exist for every resource incl. alert channels,
  escalation policies, retry strategies, dashboards, maintenance windows,
  status pages v3 + automation rules, private locations, groups.
  (https://www.checklyhq.com/docs/llms.txt)
- Terraform and Pulumi providers; doc page compares CLI vs Terraform.
- CI: GitHub Actions, GitLab, Jenkins via CLI; Vercel and GitHub deployment
  webhooks trigger checks after deploy; Vercel Deployment Protection can block a
  deployment on failing checks. Git metadata (branch, SHA) attached to test
  sessions. (https://www.checklyhq.com/docs/integrations/ci-cd/overview/)
- Public REST API with OpenAPI spec; `checkly api` raw call command; MCP server.
- Variables: global, group, check; check overrides group overrides global.
  Variables (plain, visible) vs Secrets (never shown, not readable via API/CLI,
  scrubbed from logs/traces). Dynamic secret scrubbing: any value assigned to
  `process.env.CHECKLY_SECRET_*` at runtime is scrubbed from results (for
  secrets fetched from Vault/AWS SM at runtime). Secrets also usable in alert
  channel config via `{{NAME}}`.
  (https://www.checklyhq.com/docs/platform/variables/ ,
  https://www.checklyhq.com/docs/platform/dynamic-secret-scrubbing/)
- Groups: folder + configuration template + execution unit. Shared API
  defaults (base URL as `{{GROUP_BASE_URL}}`, headers, query params, basic
  auth, assertions appended to each check), group-level setup/teardown wrapping
  check-level setup/teardown, variables, locations/strategy/frequency override,
  retries & alerting, runtime. Group run via CLI/GitHub. Checks are deactivated
  automatically when moved in/out of a group to avoid broken variable refs.
  (https://www.checklyhq.com/docs/platform/groups/)
- Alert config hierarchy: account, group (with "group overrides check"
  checkbox), check.
- Mute toggle per check (keeps running, stops alerts).
- Maintenance windows: one-off or repeating (day/week/month, end date),
  timezone-aware with explicit DST rules, scope by tags; two independent
  behaviours, "pause execution" and "silence alerts", each with its own tag set.
  Each occurrence is a "maintenance" with statuses Scheduled / In progress /
  Verifying and its own update timeline. Manual/API runs always execute.
  (https://www.checklyhq.com/docs/communicate/maintenance-windows/overview/)
- Views: saved list filters as tabs (private or shared), with counters
  (Passing/Degraded/Failing defaults), dot indicator when filters diverge,
  Reset / Save / Save as new. (https://www.checklyhq.com/docs/platform/views/)

### 1.4 Results and insights

- Check overview: summary with timeframe + location filters (only final
  results after retries count), results bar chart where each bar covers a time
  bucket and click filters the right-hand sidebar list of runs per location;
  performance section (browser: web vitals charts; API: timing breakdown;
  multistep: per-step breakdown) and location comparison.
  (https://www.checklyhq.com/docs/concepts/results/)
- Browser result: error summary by category, Playwright test steps, trace /
  video / screenshots, error log, per-page tabs with navigation timing ribbon,
  web vitals, console logs, network logs, auto screenshot on failure, job log.
- Error groups: failures grouped; RCA runs once per new error group (not per
  failure), outputs category (script bug vs infra), root cause with evidence,
  user impact, step summary, suggested fix. AI fields available in alert
  payloads and webhook templates.
  (https://www.checklyhq.com/docs/resolve/ai-root-cause-analysis/overview/)
- OpenTelemetry traces linked from check runs; export to Tempo, Honeycomb, New
  Relic, Dash0.
- Alerting: run-based escalation (N consecutive failures; cross-location
  retries are not "consecutive"), time-based (failing for Y minutes), optional
  location-based (only alert if Z% of locations fail, parallel only),
  reminders (count + interval, auto-cancelled on recovery), per-channel toggles
  for failure / degraded / recovery, notification log. Channels: email, SMS,
  phone call, Slack (app + webhook), MS Teams, Telegram, Discord, PagerDuty,
  Opsgenie, incident.io, FireHydrant, Rootly, ilert, Spike, Splunk On-Call,
  GitLab alerts, Statuspage, webhooks with Handlebars templates.
  (https://www.checklyhq.com/docs/communicate/alerts/configuration/)
- Status pages v3: components (Service or Group), five statuses (Operational,
  Under maintenance, Degraded, Partial outage, Major outage), 90-day uptime
  computed from incident impacts (major 100%, partial 30%, degraded 0%,
  maintenance 0%), automation rules that open/resolve incidents when checks
  with matching tags fail, custom domain, password protection, subscriber
  notifications, maintenance on page; manageable as code.
  (https://www.checklyhq.com/docs/communicate/status-pages/overview/)
- Dashboards (public, custom CSS), reporting + analytics API, Prometheus
  exporter.

---

## 2. Datadog Synthetic Monitoring

Positioning: codeless tests tied into the whole observability platform (APM,
RUM, logs). Docs: https://docs.datadoghq.com/synthetic_testing_and_monitoring/llms.txt

### 2.1 Test types and knobs

- API tests: HTTP, SSL, DNS, WebSocket, TCP, UDP, ICMP, gRPC.
- Multistep API tests: chained requests, extract variables (header regex, body
  regex/JSONPath/XPath), per-step "continue on failure" / "exit on failure" /
  retry, multistep subtests.
- Browser tests (recorder-based, Chrome/Firefox/Edge, laptop/tablet/mobile
  sizes).
- Mobile app tests (iOS/Android real devices).
- Network path tests (TCP/UDP/ICMP traceroute-style path visualisation).
- Goal-Based tests (preview): plain-language goal + starting URL; an agent
  explores multiple paths and passes if any branch reaches the goal; result has
  a rationale summary and step-by-step navigation.
  (https://docs.datadoghq.com/synthetics/goal_based_testing.md)
- Test Suites: collections with suite-level alerting (tests marked Critical or
  Ignored, threshold % of critical tests failing) and an auto-created SLO (7-day
  rolling, 99.9%). (https://docs.datadoghq.com/synthetics/test_suites.md)

HTTP test knobs (https://docs.datadoghq.com/synthetics/api_tests/http_tests.md):
HTTP version (1.1 / 2 / 2 with fallback), follow redirects (up to 10), ignore
cert errors, timeout, headers, cookies, client cert (mTLS), auth (Basic,
Digest, NTLM v1/v2, AWS SigV4, OAuth 2.0 client credentials / password, JWT
HS256/RS256/ES256), encode params, body types incl. GraphQL and multipart,
proxy URL + headers, "do not save response body" (privacy), pre-request
JavaScript. Assertions (max 20): body contains / not / is / matches / JSONPath
/ XPath / JSON Schema, body hash (md5/sha1/sha256), header ops, response time
`<`, status code is/is not/matches regex; plus JavaScript assertions with Chai
(`dd.expect`, `dd.should`, `dd.assert`). "Test URL" auto-adds starter
assertions on status, response time and content-type from the actual response,
and you can click the response preview to create an assertion.

Snippets: one-click presets that configure a test, e.g. Basic Auth, Performance
(shortest frequency + latency breakdown), Regions (one location in each of
AMER/APAC/EMEA), Screen sizes (browser).

"One-click" creation: typing in the URL field suggests endpoints from the API
Catalog, APM traces and similar existing tests, then prefills method, headers,
auth and variables.

Variables: local variables with built-ins `{{ numeric(n) }}`,
`{{ alphabetic(n) }}`, `{{ alphanumeric(n) }}`, `{{ date(n unit, format) }}`,
`{{ timestamp(n, unit) }}`, `{{ uuid }}`, `{{ public-id }}`, `{{ result-id }}`;
filters with pipes (`{{ VAR | urlEncode }}`); global variables (plain,
obfuscated, extracted from an existing test's response on a schedule, TOTP for
MFA, email inbox for email validation), with RBAC restriction.
(https://docs.datadoghq.com/synthetics/platform/settings.md)

Scheduling: 1 min to 1 week for API; on a schedule or on-demand. Locations on
AWS/GCP/Azure + private locations (Docker/K8s worker).

Alerting rule: "at least one location failing during the last X minutes" and
"at one moment in the last X minutes at least N locations failing". Fast retry:
X retries after Y ms. Only the final retry counts toward the total
evaluation; intermediate attempts only count for the location.
(https://docs.datadoghq.com/synthetics/guide/synthetic-test-retries-monitor-status.md)

Account defaults (settings page): default locations, browsers/devices, tags,
timeout, frequency, retries; enforced tags for usage attribution and monitor
tag policies.

### 2.2 Authoring UX

- Browser recorder: Chrome/Edge extension. The test page shows a step list on
  the left and the app in an iframe (or pop-up/incognito pop-up if the app
  refuses framing). Steps auto-recorded: click (primary/double/context), type,
  select option, upload file, drag-and-drop. Manually added: assertions
  (element content, attribute, present, checkbox state, text present/absent,
  URL, email received, custom JavaScript, downloaded file, HTTP request count),
  navigation, refresh, press key, hover, scroll, wait, run HTTP test inside a
  browser test, extract variable (pattern, element, email body, JavaScript,
  global, MFA), subtests (reuse journeys such as login; variables imported),
  per-step advanced options (custom locator, timeout, continue on failure).
  (https://docs.datadoghq.com/synthetics/browser_tests/test_steps.md)
- Step Replay: replay a single step, all steps, or a selected subset in the
  local browser while editing.
- Self-healing locators ("resilient, codeless tests").
- Export a step to Terraform; export a whole test to Terraform.
- Version history: 30 days (90 with Audit Trail); per-version diff of fields
  with author and timestamp; restore, clone, or run any version
  (`<public_id>@<version>` in CLI/API).
  (https://docs.datadoghq.com/synthetics/guide/version_history.md)
- Bits Testing (AI): describe desired coverage, it crawls from a starting URL
  (domain-restricted), from managed or private locations, using a profile of
  credentials; review mode "ask about every sensitive action" (approve/deny
  cards) or auto-approve; shows an exploration map with reasoning per node and
  generates test suites per discovered journey. Also groups existing tests into
  suites from a prompt, and can generate a test from a RUM session replay.
  (https://docs.datadoghq.com/synthetics/bits_testing.md)
- Test coverage page: which RUM actions are not covered by any browser test.

### 2.3 Automation and control

- API, Terraform provider, `datadog-ci` (run tests in CI, CI batches),
  Continuous Testing tunnel for local/staging, CI integrations (GitHub Actions,
  GitLab, Jenkins, CircleCI, Azure DevOps, Bitrise).
  (https://docs.datadoghq.com/continuous_testing.md)
- Downtimes (synthetics-specific) defined in Settings, applied to tests or
  suites in bulk, filter by tag/env/team; cannot be created from the test form.
  (https://docs.datadoghq.com/synthetics/platform/downtime.md)
- Test list: facet sidebar + query syntax (`type:api region:aws:us-east-2
  -state:paused`, wildcard, search on notification message), customizable
  columns, bulk actions, saved views.
  (https://docs.datadoghq.com/synthetics/explore.md)
- Per-test RBAC restriction.

### 2.4 Results and insights

- Test detail tabs: Activity (global uptime bar, timeline of alerts /
  recoveries / test modifications, summary panel with next steps), Test Runs
  (filter by status, run type scheduled/CI/manual, location, device; columns
  include steps completed, duration, browser, test version), Performance
  (success rate per browser, duration by browser/location/device, p75 LCP and
  CLS), Properties.
  (https://docs.datadoghq.com/synthetics/browser_tests/test_results.md)
- Browser run: per-step screenshot, step duration, page performance, errors
  (js/network), resources waterfall with CDN detection and cache status,
  optional captured XHR/fetch payloads, backend APM traces per step, RUM session
  replay link.
- Test failure: issue timeline with first/last seen, AI classification "true
  failure" vs "test misconfiguration", Bits investigation.
- Notifications: pre-filled monitor messages, template variables
  (`synthetics.attributes`), conditional Handlebars (route to Slack channel by
  failed step or status code, priority override), presets, "simulate
  notification" with sample data; Statuspage integration.
  (https://docs.datadoghq.com/synthetics/notifications.md)
- Out-of-the-box dashboards, results explorer with query + visualisations,
  SLO widgets.

---

## 3. Catchpoint

Positioning: enterprise Internet performance monitoring, biggest node network
(backbone, last mile, wireless, cloud, enterprise nodes), deep network
diagnostics. Docs: https://docs.catchpoint.com/llms.txt

### 3.1 Test types and knobs

Heartbeat (high-frequency liveness), Web (Object, Emulated, Playback from HAR,
Mobile Playback, Mobile, Chrome), Transaction (Selenium; retired 2026-03-01 with
a script converter to Playwright/Puppeteer), Playwright (Chrome, Edge),
Puppeteer, WebPageTest (Lighthouse), HTML Code, API (JavaScript-scripted), Web
Socket, Streaming, DNS (specific server or dynamic), FTP, Transport (TCP), SMTP,
IMAP, Ping (TCP/ICMP/UDP), Traceroute (InSession, TCP, ICMP, UDP, QUIC), Custom
(own code on enterprise node), NTP, MQTT, SSL (incl. certificate/public key
pinning), BGP (prefix monitoring from AS peers), Node-to-Node mesh. Since
2026-06: No-Code Transaction test (see 3.2).
(https://docs.catchpoint.com/docs/synthetic-test-types.md)

Organisation: Division > Product > Folder > Test, with settings inherited down
the tree and overridable per level (Override vs Inherit & Add for alerts).
(https://docs.catchpoint.com/docs/creating-tests.md)

Targeting and scheduling: nodes, Run On (all nodes or random subset of N),
frequency, node distribution Random (staggered) vs Concurrent, Run Schedule
(only run in these times) and Maintenance Schedule (never run in these times).
(https://docs.catchpoint.com/docs/targeting-and-scheduling.md)

Playwright advanced settings (representative of the depth): treat 4xx/5xx as
success, additional Traceroute/Ping monitor from same node, bandwidth
throttling, "debug primary host on failure" (ping + traceroute + DNS traversal
automatically on failure), debug referenced hosts, MTU discovery, enforce
failure if longer than X, filmstrip capture, per-host data, header capture on
failure / any failure, response content capture, screenshot, ignore SSL errors,
test size override, third-party zone classification, verify test on failure
(rerun from same node), viewport, zones.
(https://docs.catchpoint.com/docs/playwright-test.md)

Insights: Tracepoints (string metadata) and Indicators (numeric) extracted from
responses and available as dimensions/metrics.
(https://docs.catchpoint.com/docs/insights.md)

### 3.2 Authoring UX

- Script editor for Playwright/Puppeteer/API (JS) in the portal; scripting
  guides per type; old Selenium-based "Catchpoint Script Recorder" Chrome
  extension (broken on Chrome 102+ per their KB).
- No-Code Transaction test (2026-06 Miranda, improved 2026-08 Ganymede):
  browser recorder extension captures flows as form-based instructions, WYSIWYG
  step editor, assertions (text/element present/visible), actions incl. scroll,
  focus, key combos, playback, Edge support, and export to Playwright.
  (https://docs.catchpoint.com/docs/2026-06-miranda-release-notes.md ,
  https://docs.catchpoint.com/docs/2026-08-ganymede-release-notes.md)
- Instant tests (run once from chosen nodes) incl. WebPageTest instant test.
- MCP server (preview, 2026-03) for AI assistants to query tests, failures and
  metrics. (https://docs.catchpoint.com/docs/2026-03-triton-release-notes.md)

### 3.3 Automation and control

REST API v2/v3 with versioning policy and upcoming non-analytics usage limits,
rotational API keys, `catchpoint-cli` v1 (create/update/delete tests from flags
or a full definition file, run instant tests)
(https://docs.catchpoint.com/docs/catchpoint-cli-guide.md), Terraform provider
`catchpoint/catchpoint` 2.0.0 (2026-01-21,
https://registry.terraform.io/providers/catchpoint/catchpoint), alert webhooks
with macros and templates, test data webhooks (push every run's data, OTel
template) now configurable at folder/test level, LogicMonitor Edwin AI
integration.

### 3.4 Results and insights

Smartboard (per test: outages by location on a map, web vitals, experience
score with Lighthouse metrics, key events), Explorer (ad-hoc charts), Records
(run-level waterfall, filmstrip, headers), Apdex and % satisfied/tolerating/
frustrated, availability vs adjusted availability (purged runs excluded for SLA
accuracy), self vs third-party bottleneck %, zones. Alert triggers are very
granular: availability/% downtime, test time, content time, byte length,
content match (compare to file, compare to previous run, regex, response code,
headers), DNS answer/authority, IP address changed, BGP origin/path AS, host
failures, experience score. Conditions: # or % of runs, # or % of nodes, or
average across nodes (+ min nodes failing), within a time threshold.
(https://docs.catchpoint.com/docs/alerts.md) SLOs with burn-rate and budget
alerts (2026-09 Mimas).

---

## 4. Grafana Cloud Synthetic Monitoring

Positioning: results are Prometheus metrics + Loki logs; everything is a Grafana
dashboard/alert rule; checks are k6 under the hood.
Docs: https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/

### 4.1 Check types and knobs

The app groups types into four cards: API Endpoint (Ping, HTTP, DNS, TCP,
Traceroute), Multi Step (MultiHTTP), Scripted (k6 JS, incl. WebSocket), Browser
(k6 browser, Chromium). Frequency 10 s to 3600 s for API types, 60 s minimum for
scripted/browser, 120 s for traceroute; timeout 1 to 60 s (browser up to 180 s).
Every selected probe runs every interval (no round-robin), each probe run is a
billed execution. (https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/create-checks/checks/)

HTTP check: method, body (64 KB), headers, expected compression, proxy +
proxy connect headers, "publish full set of metrics" (histograms, off by
default to save series), TLS (skip validation, server name, CA, client
cert/key), bearer/basic auth, secrets for password/token/certs, valid status
codes (default 2xx), valid HTTP versions, SSL require/reject/ignore, regex
validations on header or body (RE2, fail-if-match by default, invert option,
allow missing header), IP version V4/V6/Any, follow redirects, cache-busting
query param name. (https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/create-checks/checks/http/)

MultiHTTP: per request target, method, headers, query params; variables from
JSONPath, regex, CSS selector (+attribute) referenced as `${name}`; assertions
Text (body/headers/status; contains, not contains, equals, starts/ends with),
JSONPath value, JSONPath exists, Regex. No implicit 200 check.
(https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/create-checks/checks/multihttp/)

k6 browser: script must import `k6/browser` and set chromium; one iteration
per execution; `check()` results become `probe_checks_total` and success rate;
thresholds not supported; 1 GB RAM on public probes; k6 version channels
(pin a major version per check, GA 2026-06).

Uptime vs reachability definitions are explicit: uptime = % of time points
with at least one successful probe; reachability = % of successful probe
executions.

### 4.2 Authoring UX

- Every check uses the same five-step form: 1 Request/Requests/Script,
  2 Uptime (what counts as success, timeout), 3 Labels (custom + cost
  attribution), 4 Execution (probes, frequency), 5 Alerting. Save is available
  from every step. Side tabs next to the form: Test (run once without saving),
  Secrets, Terraform (shows the check as Terraform config), Docs.
  (https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/create-checks/checks/#the-check-form)
- Script editor in-app with a few example scripts; editor component not named
  in docs. Bundled/minified scripts must go via Terraform/API.
- Recorder: Grafana k6 Studio desktop app records browser sessions (browser
  events recording is public preview) to HAR + events and generates k6 scripts.
  (https://grafana.com/docs/k6-studio/record-browser-events/)
- No documented AI check creation (Grafana Assistant not documented for checks
  as of this date).

### 4.3 Automation and control

REST API, Terraform (`grafana_synthetic_monitoring_check`, probe resources),
private probes (Docker agent), secrets management GA (2026-02), folders GA
(2026-10) for grouping by team/service/env, RBAC, custom labels used for alert
routing.

### 4.4 Results and alerting

- Per-check dashboard: Uptime, Reachability, Average latency, Error rate by
  probe, logs for failed checks, alert overlay toggles; any panel can be copied
  to a custom dashboard. Explore on Prometheus/Loki for everything else.
- Per-check alerts (Grafana-managed rules): Failed checks (count in window
  5m-1h), TLS expiry (days, HTTP/TCP), Latency (avg across probes, HTTP/DNS/
  Ping). Routing through notification policies matching
  `namespace=synthetic_monitoring` and custom labels. Bell icon in the list
  shows alert state. (https://grafana.com/docs/grafana-cloud/testing/synthetic-monitoring/configure-alerts/configure-per-check-alerts/)
- 2026 additions: create an SLO from a check (experimental), Knowledge Graph
  link check -> service -> dependencies, trace linking from scripted check logs.
  (https://grafana.com/whats-new/2026-09-29-create-an-slo-from-a-synthetic-monitoring-check/ ,
  https://grafana.com/whats-new/2026-10-08-synthetic-monitoring-folders-are-now-generally-available/)

---

## 5. Better Stack Uptime

Positioning: uptime + on-call + incident management + status pages in one,
simple forms, strong alerting ergonomics (phone calls, critical push).

### 5.1 Monitor types and knobs

From the create-monitor API (most precise list,
https://betterstack.com/docs/uptime/api/create-a-new-monitor/): `status` (2xx),
`expected_status_code`, `keyword`, `keyword_absence`, `ping`, `tcp`, `udp`
(needs keyword), `smtp`, `pop`, `imap`, `dns`, `playwright`. Plus heartbeats,
domain expiration and SSL expiration as attributes on monitors.

Knobs: `check_frequency` 30 s to 30 min (Playwright 1 min to 24 h; free plan
3 min), `request_timeout` (2-180 s HTTP, 500-5000 ms for port types; must be
<= frequency), `confirmation_period` (wait after first failure before opening
an incident, up to 24 h), `recovery_period` (how long up before auto-resolve:
0 to 2 h), `regions` subset of us/eu/as/au (default all), `http_method`,
`request_headers`, `request_body`, basic auth, `follow_redirects`,
`remember_cookies`, `verify_ssl`, `ip_version`, `ssl_expiration` and
`domain_expiration` days (1/2/3/7/14/30/60) with a separate
`expiration_policy_id`, `proxy_host`/`proxy_port` (used for private networks),
per-monitor alert channels `email`/`sms`/`call`/`push`/`critical_alert`,
`team_wait` (escalate to whole team after N s), `policy_id` (escalation
policy), `paused`, `monitor_group_id`, daily maintenance window
(`maintenance_days`, from/to, timezone), `metadata`. The name is a
"pronounceable_name" because it is read out on phone calls.

Heartbeats: expected period + grace, "Pending" until first ping, explicit
`/fail` endpoint and `/<exit code>` with output body for diagnostics.
(https://betterstack.com/docs/uptime/cron-and-heartbeat-monitor/)

Playwright monitor: paste a `@playwright/test` script, env vars per monitor,
retries via Playwright config, write `metadata.json` in `afterEach` to label
the incident, stateless runs. No in-app recorder; docs point to Playwright
codegen or ChatGPT. (https://betterstack.com/docs/uptime/playwright-monitor/)

Private networks: no private agent documented; recommended pattern is an
authenticated Squid proxy in your network that the monitor goes through.
(https://betterstack.com/docs/uptime/monitoring-private-networks/)

### 5.2 Alerting, incidents, status pages

- Escalation policies built from draggable steps: Escalate & alert (schedule,
  member, integration), Instructions & todo list (runbook into timeline),
  Time-based rule, Metadata rule, Resolve/remove; repeat N times then fallback
  policy; severities as reusable alert-method presets; bulk-assign a policy to
  many monitors. (https://betterstack.com/docs/uptime/escalation-policies/)
- On-call schedules, calendar sync, Slack on-call tagging, mobile app with
  critical alerts. Incidents carry a screenshot of the error and a
  second-by-second timeline (per app store listing, marketing source).
- Status pages: custom subdomain via CNAME, subscriber updates via email (all
  or per component), Slack, webhook, RSS, JSON API
  (https://betterstack.com/docs/uptime/subscribing-to-status-updates/).
- Terraform provider and REST API (v2 with monitor groups, policies).

---

## 6. New Relic Synthetics

Monitor types: Ping (HEAD/GET, validation string, custom headers, verify SSL,
bypass HEAD, redirect-is-failure), Simple browser, Scripted browser (Selenium
WebDriver JS), Scripted API, Step monitor (codeless: navigate, type, click,
assert text, assert element, secure credential), Certificate check (days to
expiry), Broken links. Each location runs once per period; Apdex T per
monitor; scripted editor has a "Validate" button that runs the script (up to a
minute); audit history of changes; monitor type immutable after creation.
NerdGraph API recommended for bulk, Terraform provider, secure credentials,
monitor downtimes, private locations via containerised job manager.
(https://docs.newrelic.com/docs/synthetics/synthetic-monitoring/using-monitors/add-edit-monitors/)

---

## 7. Elastic Synthetics

Lightweight monitors HTTP, TCP, ICMP; browser monitors as Playwright-based
"journeys" with `step()` blocks. UI path: inline script editor (single
journey, `page` and `params` in scope, no imports) or upload a script exported
from the Elastic Synthetics Recorder desktop app; "Run test" before create.
Code path: `npx @elastic/synthetics init`, `journeys/*.ts` + `lightweight/*.yaml`
+ `synthetics.config.ts`, `npx @elastic/synthetics journeys` to run locally,
`push` to deploy with a project API key, sample GitHub Actions. Private
locations via Fleet-managed Elastic Agent. From 9.4 default alert rules
(monitor status, TLS) are created automatically per monitor; maintenance
windows in advanced options; Kibana spaces scoping.
(https://www.elastic.co/docs/solutions/observability/synthetics/create-monitors-ui ,
https://www.elastic.co/docs/solutions/observability/synthetics/create-monitors-with-projects)

---

## 8. Pingdom (SolarWinds)

Uptime checks: HTTP(S) (POST data, headers, string match), HTTP Custom, Ping
(down after 3 of 5 lost), TCP (send/expect string), UDP, DNS (per server),
SMTP, POP3(S), IMAP(S). Transaction checks built only with the desktop Web
Transaction Recorder (needs a read-write API token; edit steps in the recorder,
not the web Check Editor; 60 s limit; no file upload, tabs, NTLM, press key).
RUM and page speed separate. Legacy product, little recent investment.
(https://documentation.solarwinds.com/en/success_center/pingdom/content/topics/what-is-a-check-.htm ,
https://documentation.solarwinds.com/en/success_center/pingdom/content/topics/transaction-recorder.htm)

---

## 9. Uptime Kuma (OSS)

Self-hosted, single-node, 2.5.6 released 2026-10-09. Monitor types in
`server/monitor-types` plus built-ins: HTTP(s), keyword, JSON query, TCP,
ping, DNS, push (heartbeat), Docker container, WebSocket upgrade, gRPC
(keyword), MQTT, SMTP, SNMP, SIP OPTIONS, NTP, SFTP, Steam / GameDig game
servers, Globalping (third-party probes), Tailscale ping, real browser
(Playwright/Chromium), databases (Postgres, MySQL, MSSQL, OracleDB, MongoDB,
Redis), RabbitMQ, PM2, system service, group and manual monitors. 110
notification providers. Multiple status pages mapped to custom domains,
maintenance windows, 20-second intervals, retries + resend interval, proxies,
2FA, i18n. Useful as a baseline for "breadth of cheap protocol checks" and
notification breadth.
(https://github.com/louislam/uptime-kuma , `gh api` listing of
`server/monitor-types` and `server/notification-providers`)

---

## 10. Site24x7

Web Transaction (Browser): recorder for Chrome/Edge (built-in) and Firefox
add-on, or import Selenium IDE `.side`; up to 20 steps; playback in Firefox,
Chrome or Edge; desktop and device resolutions; frequency 5 min to 1 day; 130
locations or on-premise poller; page-load timeout 1-60 s; think time between
steps; per-step "ignore on failure"; per-step response-time thresholds for
primary vs secondary locations (Trouble vs Critical); content checks (must
contain, must not contain, regex, URL); inline "Edit Web Script" with Smart
Test Playback; re-record from a chosen step (recorder replays previous steps
first); "Intelligent Capture" self-healing when IDs/CSS/XPath change;
credential profiles and TOTP global params; domain block lists; dependent
monitors; IT automation actions on alert.
(https://www.site24x7.com/help/admin/adding-a-monitor/webapplication-monitoring-realbrowser.html)

---

## 11. Cross-vendor: table stakes vs differentiators

### 11.1 Table stakes (missing any of these reads as immature)

Check types
- HTTP with method/headers/body/auth, redirects, SSL verify toggle, IP family,
  timeout; keyword present/absent.
- Assertions on status, latency, headers, body text/regex, JSONPath; invert
  ("should fail") option.
- TCP, ICMP ping, DNS (record + expected value), SSL/TLS expiry (days
  threshold), domain expiry (Better Stack, Site24x7).
- Heartbeat/cron with period + grace, explicit fail endpoint (Better Stack),
  manual "ping now" (Checkly).
- Multistep API with variable extraction between steps.
- Real-browser checks (Playwright is now the default engine; Selenium is being
  retired, e.g. Catchpoint 2026-03).

Scheduling and noise control
- Frequency down to 30 s or less for uptime (Checkly and Grafana 10 s, Better
  Stack 30 s), 1 min for browser.
- Multiple locations + private locations/agents.
- Retries with backoff; retry from same vs different location.
- Alert threshold by consecutive failures or failure duration, plus "N
  locations / X% of locations failing".
- Recovery confirmation (Better Stack recovery_period; ferricheck has
  recoveryThreshold).
- Maintenance windows (one-off + recurring, timezone aware, scope by tag) and
  per-check mute/pause.
- Degraded state separate from failed (Checkly, Site24x7 Trouble vs Critical).

Organisation
- Tags/labels, groups/folders with shared settings, search + filters, bulk
  actions (pause, assign policy, apply downtime, delete).
- Global vs group vs check variables; secrets that never render and are
  redacted from results.

Results
- Run list with status, location, duration; uptime % and response-time charts
  with percentiles (p50/p95/p99); per-location comparison.
- Browser runs: screenshots (always on failure), video, Playwright trace,
  console logs, network/waterfall, web vitals (LCP, CLS, INP, TTFB).
- Retried attempts visible under one result.

Alerting and comms
- Channels: email, SMS, Slack, MS Teams, PagerDuty, Opsgenie, webhook with
  templating; recovery notifications; reminders/renotify.
- Public status pages: components, groups, incidents with updates, scheduled
  maintenance, 90-day uptime bars, custom domain, subscribers (email at
  minimum), automatic incident from checks.

Automation
- Public REST API covering every resource; Terraform provider; a CLI that can
  run checks from CI and deploy definitions; trigger checks after deploy.

### 11.2 Differentiators (where vendors compete)

- Monitoring as code that is the same artifact as tests: Checkly constructs +
  `checkly test` / `deploy` / `trigger`, Playwright Check Suites that run an
  existing Playwright project untouched, `checkly import` to go from UI to
  code, PR-driven workflow. Elastic project monitors are the weaker version.
- AI across the lifecycle:
  - Authoring: Checkly AI Assistant (plan -> tested candidates -> approve),
    Datadog Bits Testing (autonomous crawl with approve/deny of sensitive
    actions, exploration map, generates suites), Datadog test-from-session-
    replay, Datadog Goal-Based tests (agentic pass/fail on a goal).
  - Maintenance: Checkly automatic repair gated by a stored "intent"
    (goal, outcomes, guardrails) with tested fix, PR for code-managed checks,
    restore; Site24x7 / Datadog self-healing locators.
  - Triage: Checkly RCA once per error group with category (script vs infra),
    evidence, user impact, suggested fix, included in alerts; Datadog
    "true failure vs test misconfiguration" classification.
  - Agent access: MCP servers (Checkly, Catchpoint), `llms.txt`, CLI that
    emits context for agents (`checkly skills`).
- Error grouping of failures (Checkly error groups, Datadog issues with
  first/last seen).
- Observability correlation: OTel trace per run (Checkly, Grafana), APM trace
  per browser step + RUM replay (Datadog), service graph (Grafana Knowledge
  Graph), test coverage vs real user actions (Datadog).
- Network diagnostics on failure: Catchpoint auto ping/traceroute/DNS
  traversal on failure, MTU, BGP, node-to-node; Checkly network diagnostic
  tools; Datadog network path tests.
- Version history with diff, restore, clone and run-any-version (Datadog).
- Suite-level alerting + auto SLO per suite (Datadog); SLO from a check
  (Grafana); SLO burn-rate alerts (Catchpoint).
- Notification ergonomics: conditional templating routing by failed step or
  status (Datadog), simulate notification (Datadog), AI fields in webhook
  payloads (Checkly), drag-and-drop escalation steps with runbooks and
  metadata rules, phone calls with pronounceable names (Better Stack).
- Run strategies: round-robin vs parallel (Checkly), random subset of N nodes
  + staggered vs concurrent (Catchpoint), run schedules (only run during
  business hours) (Catchpoint).
- Execution economics: Grafana "publish full set of metrics" opt-in,
  cost-attribution labels; Datadog enforced usage-attribution tags.
- Breadth of protocol checks (Catchpoint, Uptime Kuma, Datadog: UDP, gRPC,
  WebSocket, SMTP/IMAP, MQTT, NTP).

---

## 12. Authoring/editor and UI patterns worth copying

Editor page layout
- Checkly: Monaco editor occupies the page; run results/summary and a
  collapsible log panel sit beside/below it; all non-code settings move to a
  drawer behind a "Settings" button. Explicitly chosen to stop the
  scroll-past-the-form problem. Types/autocomplete for the test API and for
  templated variables (`{{` triggers completion, hover shows value source).
- Grafana: one form, five numbered steps (Request, Uptime, Labels, Execution,
  Alerting), Save enabled on every step, side tabs for Test / Secrets /
  Terraform / Docs. The "Terraform" tab rendering the current form as code is
  cheap and teaches monitoring-as-code.
- Datadog HTTP form: numbered sections top to bottom (request, assertions,
  locations, frequency, alert conditions, monitor message). "Test URL" fills a
  response preview and auto-creates starter assertions; clicking a value in the
  preview creates an assertion. Snippets prefill common configurations.
- Datadog recorder: step list on the left, live app on the right in an iframe
  (pop-up fallback), steps editable with per-step replay (single, all,
  selected) and per-step advanced options; subtests for reuse.
- Catchpoint/Site24x7 no-code: record to form-based steps, WYSIWYG edit,
  export to Playwright (Catchpoint) or re-record from step N with automatic
  replay of earlier steps (Site24x7).

Run-now / dry-run
- Every serious vendor has a run-once-without-saving action in the editor that
  executes on real infrastructure (Checkly "Test Check"/"Run request", Grafana
  "Test", Elastic "Run test", New Relic "Validate", Datadog "Test URL" / step
  replay). Output shown inline: status, assertions pass/fail, logs, and for
  browser runs screenshots/trace.

Variables and secrets UX
- Lock icon on a header/param value to encrypt and hide it (Checkly).
- `{{` autocompletion of variables in any templated field (Checkly, Datadog).
- Clear precedence: check > group > global, documented in UI.

Check list
- Saved views as tabs with live counters (Passing/Degraded/Failing), private
  or shared (Checkly). Facet sidebar + query language + bulk actions +
  customizable columns (Datadog). Check cards showing Uptime, Reachability
  and Latency plus an alert bell indicator (Grafana). Folders/groups (Grafana folders, Checkly groups,
  Catchpoint product/folder tree with inheritance).

Check detail
- Header with uptime/latency summary filtered by timeframe and location; a
  results bar chart where each bar is a time bucket and clicking filters a run
  list sidebar (Checkly). Tabs: Activity timeline that interleaves alerts,
  recoveries and config edits (Datadog), Runs, Performance (percentiles, by
  location/browser), Properties/Settings.
- Show retries as one result with an attempts dropdown.

Forms structure and progressive disclosure
- Simple required fields first (URL, locations, frequency), "Advanced
  settings" collapsed (Better Stack, Datadog, Elastic).
- Settings inherited from group/account shown as inherited with an explicit
  override control (Checkly "group overrides check", Catchpoint Override vs
  Inherit & Add).
- Moving a check between groups deactivates it until reviewed (Checkly), to
  avoid broken variable references.

Navigation
- Checkly top-level (approximate, assembled from doc references rather than a
  screenshot): Home (monitors list with views), Test sessions / Error groups,
  AI Assistant conversations, Status pages, Dashboards, Maintenance windows
  (wrench icon), alert settings, account settings.
- Datadog: Tests, Test Suites, Bits Testing, Results Explorer, Settings
  (defaults, private locations, global variables, downtimes).
- Command palette (Datadog `Cmd+K`).

---

## 13. Gaps relative to ferricheck today

Based on `docs/ARCHITECTURE.md` (checks: http, tcp, browser via ferridriver,
heartbeat; failureThreshold/recoveryThreshold per location; maintenance and
mute suppress notifications not runs) and the web routes (checks, drafts, runs,
incidents, status pages, maintenance, settings incl. secrets/locations/alerts).

Not verified against the code beyond the architecture doc and route names,
so some of these may already exist. Likely highest-value gaps, ordered by how
often competitors treat them as table stakes:

1. Degraded state (latency "degraded after" + script-level soft failure).
2. Retry policy with backoff and same/different-location choice, retries shown
   as attempts of one result; network-only retries for HTTP.
3. Location-quorum alerting (X% or N locations failing) and run strategy
   (parallel vs round-robin).
4. DNS, ICMP and SSL-only checks; domain expiry; heartbeat `/fail` and exit
   code reporting.
5. Groups/folders with shared config (base URL, headers, assertions,
   variables, locations, alert settings) and variable precedence
   check > group > global.
6. Run-now in the editor with inline output, and a code editor with
   ferridriver/Playwright-style type completion.
7. Monitoring as code: CLI to run checks from CI and deploy definitions,
   Terraform provider, "show as code" tab.
8. Error grouping of failures, then AI RCA per error group; intent-gated AI
   repair building on the existing AI drafts.
9. Version history with diff/restore for check definitions.
10. Status page: automatic incidents from tagged checks, subscribers,
    component groups, uptime from incident impact.
