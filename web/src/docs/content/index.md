---
summary: Monitor websites and APIs from public or private locations, and hear about it when they break. Start in the browser or with an agent.
---

## Start here

{% tabs %}
{% tab label="In the browser" %}
Sign up, name your organization and its first project, then paste an address. ferricheck checks it every five minutes from a location near you, and the first run arrives within seconds.

Follow the [Quickstart](/docs/get-started/quickstart).
{% /tab %}
{% tab label="With an agent" %}
Give a coding agent ferricheck's tools over MCP. In Claude Code:

```shell
claude mcp add --transport http ferricheck {% var "origin" /%}/mcp
```

Then run `/mcp` in Claude Code to sign in. Other clients are in [Quickstart with an agent](/docs/get-started/with-an-agent).
{% /tab %}
{% /tabs %}

## For agents

Every page here is also Markdown: add `.md` to its address. [llms.txt](/docs/llms.txt) lists every page with a one-line summary, and the MCP server is at `/mcp` on this host.
