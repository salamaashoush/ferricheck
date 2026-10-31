# Connected agents and agentic coding

A connected agent is an OAuth grant: a person lets a client (an MCP client
such as Claude Code, Cursor or VS Code) act as them in one organization,
with the scopes they pick, never more than their role and the
organization's agent policy allow at each request.

## Where things are

- **Account → Connected agents** (`/account/agents`): the person's own
  grants in every organization they belong to, with the organization,
  client, scopes, last use and Disconnect. `GET /api/v1/me/agents`,
  `DELETE /api/v1/me/agents/{id}`.
- **Organization settings → Security → Connected agents**: the admin view.
  Every member's grants with who authorized each and Disconnect for any,
  then the agent policy in three cards: Allow agents, Scope limit, Clients.
  `GET /api/v1/orgs/{org}/agents`, `DELETE .../agents/{id}`,
  `GET` and `PUT .../agent-policy`, all needing `agents.manage`.
- **Connect an agent**: one dialog with the setup for Claude Code, Cursor,
  VS Code and any other MCP client, each copyable. It opens from the
  Create menu, Find, and the empty state of both lists.
- **The consent screen** (`/authorize`) says what each scope lets the agent
  do in terms of its tools, pre-ticks what was asked for within what the
  person's role and the policy allow, and explains an organization whose
  policy keeps the client out.

## How others split it

- GitHub keeps a person's authorized OAuth apps under their own Settings →
  Applications, and an organization's OAuth app policy under the
  organization's settings, where owners restrict third-party access and
  approve apps; a restriction stops existing tokens reaching that
  organization at once.
- Notion keeps "My connections" in the person's settings and the
  workspace's connections, with admin controls over which may be added and
  whether its MCP server may be used, in the workspace's settings.

What we take: the person's list belongs to the person and spans every
organization; the organization's list and its policy belong to admins; a
policy change takes effect on tokens already issued. What we do not take:
GitHub's per-app approval requests. An admin lists clients directly,
since our clients are few and identified by a metadata document's host or a
registration, and a request queue would be a second workflow for one
setting.

## Decisions

- **Members on the organization page.** The organization's Connected
  agents page is admin-only (`agents.manage`) and the settings menu leaves
  it out for anyone else. A member who opens its URL reads who manages it
  and a link to their account's list. Their own agents have one home, the
  account, which also spans their other organizations; showing a second,
  partial copy in each organization would make two places for one thing.
- **The policy is enforced like the role**, in the query that loads a
  token (`auth.rs`, `agent`), at the token endpoint (codes and refreshes),
  at `/mcp`'s gate and in the event stream: off refuses every grant, a
  client off the list is refused, and the cap is intersected with the
  granted scopes and the role. Grants are kept, so turning a policy back
  reopens them. A refused token at `/mcp` answers 403 with the reason
  rather than a 401 challenge, since signing in again cannot help.
- **Clients by host or id.** A Client ID Metadata Document is trusted for
  its host, so the list names hosts (`claude.ai` covers any client whose
  document is served there); a registered client is named by its id.
  The policy's list offers every client that connected to the
  organization.
- **Every change is audited** (`agent.policy_updated` with before and
  after) and announced as `agent.updated`, which refreshes both lists.
- **Create offers Connect an agent** to whoever sees the menu; a viewer,
  who may make nothing else, reaches it from Find and their account.
