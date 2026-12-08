---
summary: How coding agents sign in, drive live browsers in-band over /mcp, read MCP resources, and invoke workflow prompts.
---

Coding agents connect to ferricheck's streamable HTTP MCP server at `/mcp`
(or scoped to `/mcp/{org}/{project}`) using OAuth or an organization API key
(`Authorization: Bearer`). Every tool is gated by the caller's roles and
scopes, and every action lands in the audit log. See the full tool catalog
in the [MCP reference](/docs/mcp).

## Browser sessions and in-band browser tools

The session lifecycle tools `create_session`, `list_sessions`, `get_session`,
`connect_session`, `extend_session` and `end_session` open a browser on a
location's runner and hand the agent its connect URL (for CDP or direct
ferridriver MCP access). An agent's OAuth access token is accepted at the
session endpoints as well as at `/mcp`.

Agents can also drive any live `mcp` browser session **in-band over `/mcp`**
(enabled via `?toolsets=browser` or the default full toolset) without opening
a second connection, using 9 browser session tools:

- `session_snapshot`: capture the page's compact accessibility tree (with optional `interactive_only` filtering).
- `session_extract`: extract structured text, tables, or DOM values from the current page.
- `session_run_script`: execute a TypeScript/ferridriver snippet against the live session.
- `session_run_bdd`: run Gherkin/BDD steps directly inside the live browser session.
- `session_diagnostics`: read recent console errors, failed network requests, and page exceptions.
- `session_screenshot`: capture a viewport or full-page screenshot.
- `session_search_page`: search rendered page text and DOM nodes by query or pattern.
- `session_webmcp_tools`: discover WebMCP tools declared on the page and its iframes, including descriptions and `inputSchema`.
- `session_webmcp_call`: invoke a discovered WebMCP tool and return its structured response.

People can watch what the agent does on the session's page. When the agent
needs a person (a one-time code, a CAPTCHA), `request_human` shows its
instructions on the page with **Done** and **Give up** and waits, five
minutes by default and at most fifteen, for the answer; whoever may drive
the session answers.

## MCP resource templates

Clients that support MCP Resources can fetch structured JSON bundles and
binary artifacts directly by URI:

- `ferricheck://runs/{run_id}/context` — one-call root-cause bundle (consecutive failures, `lastPass`, diff, value changes, sibling runs).
- `ferricheck://runs/{run_id}/network` — captured HTTP requests, console messages and trace frames for a run.
- `ferricheck://runs/{run_id}/artifacts/{name}` — screenshots, traces, videos, HAR or error context (UTF-8 text or base64 blob).
- `ferricheck://sessions/{session_id}/evidence` — live or archived session status, DevTools console/network logs and timeline.
- `ferricheck://agent-runs/{run_id}/transcript` — full transcript, tool calls, budget usage and proposed/executed actions.
- `ferricheck://incidents/{incident_id}` — incident state, severity, linked checks/runs, status reports and timeline.

## MCP workflow prompts

Five built-in MCP prompts guide multi-step investigations and authoring workflows:

- `triage-incident` — inspect run context, failed network calls, screenshots and AI diagnosis, then post root-cause findings.
- `author-browser-check` — draft, dry-run with `test_check`, verify and save a resilient browser check.
- `draft-postmortem` — gather an incident's timeline, failing/recovering runs and follow-ups into a blameless postmortem.
- `heal-flaky-suite` — inspect failing/flaky suite tests, pull `/heal-hints`, reproduce live with `session_snapshot` and `session_run_script`, and propose a fix.
- `audit-webmcp-site` — open a live session, discover WebMCP tools with `session_webmcp_tools`, test read-only tools and author a verified `webmcp` check.
