---
summary: What ferricheck watches, where it runs from, and the four ways to drive it.
---

ferricheck runs synthetic checks against your websites and APIs on a schedule, from locations around the world or inside your own network. When a check fails it opens an incident, tells the people who need to know, and can say so on a public status page.

## What it checks

- **APIs and jobs**: HTTP requests with assertions on status, headers, body and timing; multistep API flows; heartbeats your cron jobs send.
- **Browsers**: scripted journeys in a real browser, page performance with Core Web Vitals, and accessibility audits.
- **Networks**: TCP connections, DNS answers and SSL certificates.

Browser checks are [ferridriver](https://github.com/salamaashoush/ferridriver) scripts, written by hand, recorded in a browser, or drafted by AI from a sentence describing the journey. A scheduled run is always a plain script; AI never sits in the path of a run.

## How it is organized

An **organization** holds people, billing and shared settings. Its **projects** hold the monitoring of one product or team: checks and their runs, incidents, test suites and the values checks read. [Concepts](/docs/get-started/concepts) names every piece.

## Four ways to drive it

- **The web app**, where this page lives.
- **The CLI**, `ferricheck`, for monitoring as code: checks declared in a `ferricheck.toml` beside your code, tested and deployed from a terminal or CI.
- **The REST API** under `/api/v1`, described by an OpenAPI document at `/api/openapi.json`.
- **The MCP server** at `/mcp`, which gives a coding agent the same tools; see [Quickstart with an agent](/docs/get-started/with-an-agent).

All four act as a person or an API key, with the same roles and scopes, so anything one can do the others can too.

## Next

Start with the [Quickstart](/docs/get-started/quickstart): a first check and its first run take about a minute.
