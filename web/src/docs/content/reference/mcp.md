---
summary: Every tool the MCP server offers, with its arguments, the scope it needs and the API operation it calls.
---

The MCP server is at `/mcp` on this host, {% var "origin" /%}, over streamable HTTP. Clients sign in with OAuth, where the person picks the organization and the scopes; one without OAuth sends an API key as `Authorization: Bearer`. [Quickstart with an agent](/docs/get-started/with-an-agent) has the setup for each client.

A tool the credentials' scopes do not reach is not offered at all, so an agent granted `incidents:write` alone never sees `deploy`. Every tool calls one API operation, linked from each, and returns structured content matching its output schema.
