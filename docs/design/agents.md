# Connected agents and agentic coding

A connected agent is an OAuth grant: a person lets a client (an MCP client
such as Claude Code, Cursor or VS Code, or the ferricheck CLI) act as them
in the organizations they tick, with the scopes they pick, never more than
their role and each organization's agent policy allow at each request.

## Several organizations

A person in several organizations connects an agent once and ticks each
organization it may act in; none is ticked for them when there is more
than one. Every MCP tool takes an `org`, which it needs when the grant
names more than one, and `list_organizations` says which it reaches and
what it holds in each. `/mcp/{org}` and `/mcp/{org}/{project}` are
endpoints of their own (their own OAuth resource, so their own tokens):
consent there is for that organization, or that project, alone, and their
tools leave out the arguments they fix. A client that keys its servers by
URL can so hold one connection per organization.

How others do it: GitHub's MCP server and Sentry's take the organization
on each tool call under one token across organizations, Supabase's takes a
project id, Cloudflare's an account id; Sentry (`/mcp/{org}/{project}`),
Vercel (`/{team}/{project}`) and Supabase (`?project_ref=`) narrow a
connection by its URL and hide what it fixes. Linear's, Atlassian's and
Notion's bind a connection to one workspace, which their users ask to
lift. Unlike Sentry, whose path is a default a call may override, the path
here is the token's audience and the grant names nothing else.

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
  VS Code, the CLI and any other MCP client, each copyable. It opens from
  the Create menu, Find, and the empty state of both lists.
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
  document is served there); a registered client and the CLI are named
  by id. The policy's list offers every client that connected to the
  organization, and the CLI.
- **Every change is audited** (`agent.policy_updated` with before and
  after) and announced as `agent.updated`, which refreshes both lists.
- **Create offers Connect an agent** to whoever sees the menu; a viewer,
  who may make nothing else, reaches it from Find and their account.

## Agentic coding

- **Scopes.** The MCP endpoint's challenge and resource metadata name every
  scope a tool needs, read from the route table (`mcp::offered_scopes`);
  a test fails when a tool's scope is not offered. The MCP specification
  lets `scopes_supported` be a minimal set with step-up for the rest; we
  offer them all because the consent screen already lets the person untick
  any, and a step-up nobody's client implements leaves tools failing.
- **The CLI's login.** `ferricheck login` is an OAuth client of the server's
  own, `ferricheck-cli`, as `gh` and `vercel` are of theirs: the browser
  with a loopback redirect (RFC 8252), or a code typed elsewhere (RFC 8628)
  over SSH or with no display, as `gh auth login` falls back to. What we do
  not take: `gh`'s keychain storage. A file readable by its owner only, per
  server and organization, works the same on every platform and in
  containers; a keychain is a later option behind the same store.
- **Resources.** Each grant is for one resource (RFC 8707), the MCP
  endpoint or the API. One grant covering both would let a token copied
  from an MCP client's store drive the API, which the MCP specification's
  token audience rules forbid; two grants cost the person one more consent
  when they use both, which is rare and visible.
- **Suites from MCP alone.** A suite needs ferridriver's listing before it
  runs, and listing loads the specs, which is customer code, so it cannot
  run in the control plane. A `listing` job runs it on a worker, sandboxed
  as a unit would be; `run_suite_files` ships the files inline, waits for
  the listing and starts the run.

### What else slowed an agent's loop

- Fixed: a viewer-level `forbidden` and a policy refusal read the same,
  so the tool advice blamed the role. A policy refusal is now `denied`,
  with advice to ask an administrator.
- Fixed: `ferricheck skills | head` panicked on the closed pipe; stdout
  goes through one writer that exits quietly, and `println!` is denied.
- Fixed: every command needed `FERRICHECK_URL`, `FERRICHECK_ORG` and a key
  set by hand; a login now names all three.
- Fixed: an MCP-only agent could not run what it wrote (`run_suite_files`).
- Left: tools a credential's scopes refuse are hidden from `tools/list`
  rather than listed and refused. Listing them would put tools in front
  of a model that can never call them; the consent screen and the refusal
  message say what to grant instead.
- Left: `ferricheck run` still lists with the developer's own ferridriver.
  Shipping needs the listing first, to send spec files git ignores, and
  a machine running a suite has ferridriver anyway; a worker listing it
  would add a round trip to every run.
- Left: `diagnose_run` explains a check's run, not a suite test.
  `list_failing_tests` gives each attempt's error and artifact names,
  which is what a coding agent reads to fix a test; a model diagnosis of a
  suite test is a feature of its own.
