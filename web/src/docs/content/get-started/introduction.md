---
summary: What ferricheck watches across 14 check kinds, how SLOs and change events fit in, and how to drive or self-host it.
---

ferricheck runs synthetic checks against your websites, APIs, networks, and AI endpoints on a schedule, from locations around the world or inside your own network. When a check fails it opens an incident, tracks error-budget burn against your [SLOs](/docs/respond/slos), correlates regressions with [change events](/docs/respond/change-events), tells the people who need to know, and can say so on a public status page.

## What it checks (14 check kinds)

- **APIs and jobs**: `http` requests with assertions on status, headers, body, JSON paths and timings; `api` multistep request flows that pass extracted values between steps; and `heartbeat` dead-man's switches your cron jobs ping.
- **Networks**: `tcp` socket connections and banner checks, `dns` record and latency assertions, and `ssl` certificate expiry, chain and TLS protocol checks.
- **Browsers and frontend quality**: `browser` scripted journeys in a real browser (Chromium, Firefox, WebKit, or Lightpanda), `performance` checks tracking Core Web Vitals, `accessibility` audits powered by axe-core, `audit` checks inspecting security headers, console errors and page hygiene, and `heap` memory-leak checks measuring JS heap growth across repeated interactions.
- **AI and agent protocols**: `mcp` checks exercising Model Context Protocol servers and tool calls, `llm` checks validating model endpoints, latency and structured JSON output, and `webmcp` checks discovering and calling browser-exposed WebMCP tools.

Browser checks are [ferridriver](https://github.com/salamaashoush/ferridriver) scripts or Cucumber `.feature` files, written by hand, recorded in a browser (`ferricheck record` or live session recording), or drafted by the built-in [agent](/docs/monitor/agent). A scheduled run is always deterministic; AI never sits in the path of a scheduled check run.

## Respond, measure, and correlate

- **[SLOs and error budgets](/docs/respond/slos)**: turn judged check runs into rolling availability or latency-budget SLOs with Google SRE multi-window burn-rate alerts.
- **[Change events](/docs/respond/change-events)**: record deployments, config changes and feature flags from 6 inbound webhook providers, the CLI, or `ferricheck deploy --record-change`, overlaid directly onto check charts and incident timelines.
- **[Incidents](/docs/respond/incidents) and [status pages](/docs/respond/status-pages)**: automatic incident grouping, cooldown reopen, on-call escalations, public status pages, and blameless postmortems.

## How it is organized

An **organization** holds people, billing, audit destinations and shared settings. Its **projects** hold the monitoring of one product or team: checks and their runs, SLOs, change events, incidents, test suites and the values checks read. [Concepts](/docs/get-started/concepts) names every piece.

## Five ways to drive it

- **The web app**, where this page lives.
- **The CLI**, `ferricheck`, for [monitoring as code](/docs/automate/monitoring-as-code) (`ferricheck.toml`), interactive recording (`ferricheck record`), Playwright migration (`ferricheck migrate playwright`), and CI [test suites](/docs/automate/test-suites).
- **The [Terraform provider](/docs/automate/terraform)**, managing checks, SLOs, change event sources, alerting, status pages, variables, locations, roles and SIEM destinations declaratively.
- **The REST API** under `/api/v1`, described by an OpenAPI document at `/api/openapi.json`.
- **The [MCP server](/docs/mcp)** at `/mcp`, giving coding agents full monitoring tools, 9 in-band browser session tools, resource templates and guided prompts; see [Quickstart with an agent](/docs/get-started/with-an-agent).

All interfaces act as a person or an API key, with the same roles and scopes, so anything one can do the others can too.

## Self-hosting

ferricheck is source-available under **FSL-1.1-ALv2** and runs on your own infrastructure with a single command (`ferricheck selfhost init --up`), multi-replica Docker Compose, or Kubernetes via Helm — with sandboxed browser runners, BYOK AI providers, OTLP tracing, and granular SSRF egress controls. See [Self-hosting overview](/docs/self-hosting/overview) and [Deploying](/docs/self-hosting/deploying).

## Next

Start with the [Quickstart](/docs/get-started/quickstart): a first check and its first run take about a minute.
