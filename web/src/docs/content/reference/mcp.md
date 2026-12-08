---
summary: Every tool, in-band browser session tool, resource template, and workflow prompt the MCP server offers.
---

The MCP server is at `/mcp` on this host, {% var "origin" /%}, over streamable HTTP (or scoped to `/mcp/{org}/{project}`). Clients sign in with OAuth, where the person picks the organization and the scopes; one without OAuth sends an API key as `Authorization: Bearer`. [Quickstart with an agent](/docs/get-started/with-an-agent) has the setup for each client.

A tool the credentials' scopes do not reach is not offered at all, so an agent granted `incidents:write` alone never sees `deploy`. Every tool calls one API operation, linked from each, and returns structured content matching its output schema.

## In-band browser session tools

Pass `?toolsets=browser` (or connect to the default toolset) to drive any live `mcp` browser session directly over `/mcp` without a separate CDP connection:

- `session_snapshot` — compact accessibility tree snapshot of the active page (with optional `interactive_only`).
- `session_extract` — extract structured text, tables, or DOM data from the page.
- `session_run_script` — run a TypeScript/ferridriver script against the live browser.
- `session_run_bdd` — execute Gherkin/BDD steps inside the live browser session.
- `session_diagnostics` — fetch console messages, uncaught errors, and failed network requests.
- `session_screenshot` — capture a viewport or full-page screenshot.
- `session_search_page` — search rendered text and matching DOM nodes on the page.
- `session_webmcp_tools` — list WebMCP tools declared on the page and its iframes, including `inputSchema`.
- `session_webmcp_call` — invoke a discovered WebMCP tool and return its response.

## Resource templates

The server advertises six read-only MCP resource templates:

- `ferricheck://runs/{run_id}/context` — root-cause bundle for a check run.
- `ferricheck://runs/{run_id}/network` — network log, console entries and trace frames.
- `ferricheck://runs/{run_id}/artifacts/{name}` — binary or text run artifact (screenshot, trace, video, HAR).
- `ferricheck://sessions/{session_id}/evidence` — live or archived browser session evidence bundle.
- `ferricheck://agent-runs/{run_id}/transcript` — built-in agent transcript, tool calls, budget usage and actions.
- `ferricheck://incidents/{incident_id}` — incident metadata, linked checks/runs, status reports and timeline.

## Workflow prompts

Five built-in prompts are exposed via `prompts/list` and `prompts/get`: `triage-incident`, `author-browser-check`, `draft-postmortem`, `heal-flaky-suite`, and `audit-webmcp-site`. See [Agents and MCP](/docs/automate/agents) for usage details.
