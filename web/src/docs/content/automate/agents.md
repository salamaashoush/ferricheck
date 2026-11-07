---
summary: How coding agents sign in, what they may do, and how an organization's policy limits them.
---

The MCP tools `create_session`, `list_sessions`, `get_session`,
`connect_session`, `extend_session` and `end_session` open a browser and
hand the agent its connect URL, which it then uses directly: a CDP library,
or ferridriver's MCP tools on the session's `mcp` endpoint. An agent's OAuth
access token is accepted at the session endpoints as well as at `/mcp`.
People can watch what the agent does on the session's page. When the agent
needs a person (a one-time code, a CAPTCHA), `request_human` shows its
instructions on the page with Done and Give up and waits, five minutes by
default and at most fifteen, for the answer; whoever may drive the session
answers.
