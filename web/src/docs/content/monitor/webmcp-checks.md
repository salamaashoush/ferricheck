---
summary: Inspect in-page WebMCP tool declarations in Chromium, enforce safety annotations and input schema hashes, and assert on read-only calls.
---

A **WebMCP** check loads your web application in Chromium with WebMCP enabled, discovers the tools your page registers for browser agents, verifies their safety annotations and schemas, and optionally invokes read-only tools to verify end-to-end behavior.

Open {% app path="/[org]/[project]/checks/new" %}New check{% /app %} and pick **WebMCP** to create one.

## Discovery scope

- **Page URL**: the page to load in Chromium (supports `{{NAME}}` variables and secrets).
- **Discover across all frames**: when enabled, inspects embedded iframes in addition to the top-level document.
- **Forbid unlisted tools**: fails the run whenever the page advertises a tool that is not explicitly declared in your **Expected tools** list, catching accidental exposure of unreviewed actions.
- **Setup script (optional)**: async JavaScript executed after navigation and before discovery (for example signing in or navigating to an authenticated view). `page`, `context`, and `browser` are in scope.

## Expected tools and safety invariants

For each expected tool, configure:

- **Tool name**: exact tool identifier registered by the page.
- **readOnly invariant**: require `readOnly: true`, `readOnly: false`, or accept `any`.
- **consequential invariant**: require `consequential: true`, `consequential: false`, or accept `any`.
- **Pinned inputSchema SHA-256**: optional 64-character hex digest of the tool's JSON Schema so breaking parameter changes fail immediately.

## Read-only tool calls

Under **Read-only tool calls**, define ordered invocations executed after discovery:

- Specify the tool name and JSON arguments object (supporting `{{NAME}}` placeholders).
- Toggle **Expect error** to test negative validation paths.
- Attach result assertions to verify returned payloads and fields.

{% callout tone="warn" %}
Use **Read-only tool calls** only for side-effect-free queries against production, or target a staging environment with dedicated test credentials.
{% /callout %}
