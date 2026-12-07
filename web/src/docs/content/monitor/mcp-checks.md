---
summary: Monitor Streamable-HTTP Model Context Protocol servers for availability, OAuth discovery, schema drift, and tool call contracts.
---

An **MCP** check exercises a Streamable-HTTP Model Context Protocol endpoint the way a real AI client does. Each run performs an MCP `initialize` handshake, inspects `tools/list`, validates schema stability, and runs any ordered `tools/call` assertions you configure.

Open {% app path="/[org]/[project]/checks/new" %}New check{% /app %} and pick **MCP** to create one.

## Contract and discovery

- **Endpoint URL**: Streamable-HTTP MCP server URL (for example `https://mcp.example.com/mcp`), supporting `{{NAME}}` project variables and secrets.
- **Max latency (ms)**: optional end-to-end ceiling for the check run.
- **OAuth protected-resource discovery**: when enabled, verifies the server's RFC 9728 `/.well-known/oauth-protected-resource` metadata document.
- **Expected tools**: comma-separated tool names that must be advertised by `tools/list`. Missing tools fail the run.
- **Pinned tools schema SHA-256**: optional 64-character hex digest of the canonical sorted `tools/list` descriptors. Pin this hash to alert immediately when a deploy silently changes tool signatures or descriptions.

## Ordered tool calls

Under the **Tool calls** tab, add one or more `tools/call` steps executed in order after `initialize` and `tools/list`:

- Provide the tool name and a JSON object of arguments (supporting `{{NAME}}` variables and secrets).
- Toggle **Expect error** for negative contract tests where the server must reject invalid inputs.
- Attach result assertions against the tool response body, JSON paths, or latency.

## Authentication and TLS

Add bearer tokens or custom headers under **Headers** (for example `Authorization: Bearer {{MCP_TOKEN}}`). For internal MCP servers reached through a [private location](/docs/monitor/private-locations) or [tunnel](/docs/monitor/tunnels), configure custom CA bundles or client certificates under **TLS**.
