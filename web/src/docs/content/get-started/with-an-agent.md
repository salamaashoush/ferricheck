---
summary: Connect Claude Code, Cursor, VS Code or any MCP client to ferricheck, and let it write and run checks for you.
---

ferricheck serves an MCP server at `/mcp`. An agent connected to it can list projects and locations, try a check before saving it, create and change checks, run them, work incidents and run test suites, with no more access than you grant.

## Connect your client

Each client signs in the same way: it opens ferricheck in your browser, where you sign in, tick the organizations it may act in and choose what the agent may do. The agent then acts as you, within those scopes and your role in each organization. With more than one organization, the agent names the one it means on each call.

To keep a connection to one organization, or one project, add its own address instead. Its tools then leave out what the address fixes:

```text
{% var "origin" /%}/mcp/<organization>
{% var "origin" /%}/mcp/<organization>/<project>
```

{% tabs %}
{% tab label="Claude Code" %}
Run this in a terminal, then start Claude Code and run `/mcp` to sign in.

```shell
claude mcp add --transport http ferricheck {% var "origin" /%}/mcp
```
{% /tab %}
{% tab label="Cursor" %}
Add this to `~/.cursor/mcp.json`, or to `.cursor/mcp.json` in a project, then choose **Connect** beside ferricheck.

```json
{
  "mcpServers": {
    "ferricheck": { "url": "{% var "origin" /%}/mcp" }
  }
}
```
{% /tab %}
{% tab label="VS Code" %}
Run this in a terminal, then start the server from the MCP view.

```shell
code --add-mcp '{"name":"ferricheck","type":"http","url":"{% var "origin" /%}/mcp"}'
```
{% /tab %}
{% tab label="Other clients" %}
Any MCP client that speaks streamable HTTP and OAuth connects to the endpoint below. A client without OAuth sends an API key as `Authorization: Bearer` instead.

```json
{
  "mcpServers": {
    "ferricheck": { "type": "http", "url": "{% var "origin" /%}/mcp" }
  }
}
```
{% /tab %}
{% /tabs %}

## Ask for a check

Once connected, ask in plain words. The project's slug is in the address of any of its pages.

```text
Using the ferricheck MCP server, add an uptime check for https://example.com
to project {% var "project" /%} in {% var "org" /%}. Run it once with test_check
and save it with create_check when it passes.
```

The agent calls `list_locations` to pick where the check runs, `test_check` and `wait_for_job` to run it without saving, and `create_check` to save it. Its first scheduled run follows at once.

## What an agent may do

- **Scopes.** The consent screen ticks what the client asked for, within what your role allows; untick anything it should not have. A tool the agent was not granted is not offered to it at all.
- **Confirmation.** Changes that delete checks or touch many at once answer with a plan and wait for a confirmation the agent must ask you for.
- **Your organization's policy.** Admins can turn agents off, cap their scopes or allow only some clients, under {% app path="/[org]/settings/agents" %}Settings, then Connected agents{% /app %}. A change applies to agents already connected.
- **Disconnecting.** Your own agents are listed in {% app path="/account/agents" %}your account, under Connected agents{% /app %}, with Disconnect beside each.
