# Onboarding and documentation

How a new person gets from sign-up to a first green run and a working
team, and the public documentation site that teaches the rest. `DESIGN.md`
holds the components; `projects.md` holds the access model this flow
respects; `agents.md` holds connected agents and `ferricheck login`.
Research with sources is `research.md`, section 14. This is the design for
review; nothing below is built yet.

## What exists today

- **Sign-up** (`/_auth/signup`): name, email, password, and "Team name",
  which creates an organization in the same request
  (`SignupRequest.organization`). GitHub and Google sign-ups create no
  organization and land on `/onboarding`, which asks for one. An invitation
  sign-up (`?invitation=`) skips the team field.
- **Onboarding** (`/_app/onboarding`, `/_app/onboarding/$org`): name the
  organization, then the first project ("What are you monitoring first?",
  name and slug, "Step 2 of 2"), landing on the project's overview.
- **The empty overview** (`$org/$project/index.tsx`): one EmptyState,
  "Monitor your first site", holding `QuickStart` (paste an address: an
  HTTP check every five minutes and, ticked by default, a performance check
  every hour), then New check, Record a journey and Write one with AI, and
  under it a Section "Deploy from code" with a `ferricheck.toml` naming the
  project. The first run is due at once (`FirstRun::Now`), and QuickStart
  opens the new check's page, where the run arrives over the event stream.
- **An organization with no project** (`$org/index.tsx`, `NoProject`): the
  New project fields inline, or for someone who may not create one, who
  can add them.
- **Invitations**: Members → Invite member (email, role, optional project
  memberships); `/invite?token=` looks the invitation up signed out, then
  Accept, Create an account or I already have an account. Accepting lands
  on the organization's Projects page.
- **CI**: Suites → Set up CI (`suites/setup.tsx`), a page of instructions
  and live state: trust policies, a job per provider, and "Waiting for the
  first run…" until a suite run arrives. Trust policies themselves are
  Project settings → CI.
- **Agents**: the Connect an agent dialog (`connect-agent.tsx`) with a tab
  per client, from Create, Find and both Connected agents lists;
  `ferricheck login` (browser or `--device`); `ferricheck skills`, which
  prints the rules, every command and MCP tool, and recipes as Markdown,
  read from the clap definitions and `mcp::tools()` and tested against
  both.
- **Reference**: the server serves Scalar at `/api/docs` over
  `/api/openapi.json`; the user menu's "API reference" and the API keys
  page link to it. Operator and user guidance lives in `docs/OPERATING.md`
  (2,700 lines, both audiences mixed) and `docs/scripting.md`.
- **No CLI distribution.** The images workflow publishes three container
  images on a tag; there is no binary release, install script or package,
  so a person outside this repository cannot install `ferricheck`.

## Bugs found while exploring

Reproduced on a scratch stack (API 8491, web 3491, database
`ferricheck_onb_explore`) at 3aaae25, dark mode, 1280 by 800:

1. **`/api/docs` is a blank page behind the web app.** The page loads
   Scalar from `cdn.jsdelivr.net`; the web server's CSP (`script-src 'self'
   'unsafe-inline'`) refuses it, so "API reference" in the user menu and on
   API keys opens an empty document. Replaced by `/docs/api` (phase 3);
   until then the links are dead.
2. **QuickStart's error names a page that moved**: "add a runner under
   Settings → Locations". Locations is a sidebar section.
3. **The empty overview wraps at 1280**: New check and Record a journey on
   one row, Write one with AI alone on a second (checklist 15 and 16).
4. **Containers capped in routes**: `NoProject` wraps its form in `Panel
   className="max-w-xl"`, and both onboarding routes rebuild the auth frame
   by hand with `max-w-sm` (checklist 7 and 20).
5. **Two names and two paths for the organization**: password sign-up asks
   for a "Team name", everything after says organization, and provider
   sign-ups are asked on `/onboarding` instead.
6. **An invitee retypes their address.** The sign-up reached from an
   invitation starts with an empty Email field; the server then refuses any
   address but the invited one.
7. **The invitation email** reads "You have been invited to join Acme as
   member." (no article, no inviter, no project) (`api/orgs.rs`).
8. **An invitee lands on Projects** even when the invitation named one
   project, which is the only thing they reach.
9. **Set up CI's jobs never install the CLI**, nor ferridriver, which
   `ferricheck run` lists the suite with; a copied job fails with "command
   not found". The empty overview's "Deploy from code" and Connect an
   agent's CLI tab start at `ferricheck deploy` and `ferricheck login` the
   same way.
10. **The OpenAPI document is too thin to publish**: 128 of 401 operations
    have no doc comment, so no summary; the rest put a whole paragraph in
    `summary` and nothing in `description`; no operation says which scope
    it needs, though `scopes::for_route` knows; web-only routes (`/oauth/
    requests/...`, `/auth/*`) are mixed with the API.
11. **`DESIGN.md` lost four lines in a merge.** Merge 0844641 replaced
    two items of "Modal, page or inline" (browser files and variable
    versions, channels and routes) and the end of the page list with two
    copies of the command menu's sentence.
12. **An organization can take a slug the web app routes elsewhere.**
    `create_org` refuses no slug, so an organization named "Device" gets
    `device`, and its home `/device` renders the device sign-in page
    (reproduced; its deeper pages work). `account`, `onboarding`,
    `authorize`, `login`, `signup`, `invite`, `respond`, `status` and the
    rest collide the same way, and `docs` will. Fix: a reserved list for
    organization slugs, and a web test that every top-level segment of
    the route tree is refused by `POST /orgs`, so a new route cannot
    reopen it.
13. **ferridriver, for the ferridriver lead** (seen through the MCP
    server's `run_script`, CDP): `page.url()` keeps the last full
    navigation's URL after `history.pushState`, so `waitForURL` on a client
    side route never matches; and `waitForURL(..., { timeout: 2000 })`
    waits the default 30 s. Repro: `goto` any page, `pushState` to
    `/pushed`, `page.url()`, `waitForURL(/pushed/, { timeout: 2000 })`.
    The web e2e specs pass their URL assertions, so it may be the MCP
    binding only.

Bugs 1 to 10 and 12 are fixed by the phases below (12 first, before
`/docs` exists), each with its regression test and negative control; 11
is fixed beside this document; 13 goes to the ferridriver lead.

## Principles

1. **Progress is derived, never ticked.** A step is done because the thing
   exists (a check, a passed run, a second member), read from the database
   on every request. Whatever made it (the web app, the CLI, an agent, a
   deploy from CI) completes the step, and nothing goes stale.
2. **One home.** The setup guide lives on the project's overview and
   nowhere else; docs, Find and the empty states link to it.
3. **Everything after the project is skippable.** Creating the
   organization and its first project is the one required step, because
   every URL and deploy file names them (`projects.md`). The guide can be
   dismissed at any point and reopened.
4. **Three ways in, one state.** Each step offers the browser, code and an
   agent; all three land in the same derived state, which the overview
   shows live.
5. **Show the real thing.** Snippets carry the reader's own origin,
   organization and project; the waiting step shows the run, its location
   and its time, never a fake.
6. **Never trap.** A wait always says what it waits on and offers the way
   out (open the check, change the location, skip).

## The first-run flow

### 1. Account

`/signup` creates an account only: Name, Email, Password, or GitHub and
Google. The "Team name" field and `SignupRequest.organization` go; the
organization is named in one place for every path (bug 5). The page says
"Free for up to 20 checks. No credit card needed." as today.

From an invitation the form shows "Join Acme" and the invited address in a
read-only Email field: `GET /invitations/lookup` answers `email`, which the
token holder received it at (bug 6). The lookup still answers only to the
token, so it proves nothing new.

### 2. Organization and first project, one screen

`/onboarding` (auth frame without the showcase, DESIGN.md Auth):

```
ferricheck

Set up your organization                               (type-stat)
Teammates, billing and shared settings live in an organization;
its projects hold the checks.

Organization name   [ Acme                         ]
                    example.com/acme · Change
First project       [ Storefront                   ]
                    One product's or team's monitoring.
                    example.com/acme/storefront · Change

[            Create organization            ]
```

- Both slugs are derived as the names are typed and shown as the URL they
  make, in `type-meta` `faint`; Change reveals the slug field. The project's
  slug is in every URL and deploy file, which the hint says once.
- One request, one transaction: `POST /api/v1/orgs { name, slug?, project:
  { name, slug? } }` creates the organization, the membership, the project
  and the creator's project membership. A failure names its field
  (`ApiError::invalid`, `taken` for a slug), and nothing half-made is left,
  so there is no "step 2 of 2" to resume. `/onboarding/$org` goes.
- New organization in the organization switcher opens the same screen.
- It lands on the project's overview.

Rejected: two screens as today (two requests, a half state to resume, and
the second screen repeats the first's frame for one field); organization
only, with a default project made for it (`projects.md` decided an
organization has no project until one is named, since the slug is
forever).

### 3. The setup guide, on the overview

The overview of a project whose guide is open for the person (not every
step done, not dismissed by them) shows the guide. With nothing in the
project it is the whole page, replacing the single EmptyState (DESIGN.md
Dashboard and "Empty and first-run states" change accordingly):

```
Storefront / Overview                                          (top bar)
Overview                                                         (H1)
Set up Storefront: monitor something, watch it run, then bring
your team and your pipeline.                       3 steps left  [Dismiss]

+--------------------------------------------------------------------------+
| (1) Monitor something                                                    |
|     [Paste an address] [From code] [With an agent]          (line tabs)  |
|     [ www.example.com                          ][-> Monitor ]            |
|     [x] Also track its Core Web Vitals every hour                        |
|     Or build one: New check · Record a journey · Write one with AI       |
|--------------------------------------------------------------------------|
| (2) Watch it run              waiting for step 1                         |
|--------------------------------------------------------------------------|
| (3) Hear when it fails        Failures email you and Acme's admins.      |
|                                                       [Add a channel…]   |
|--------------------------------------------------------------------------|
| (4) Invite your team                                  [Invite member…]   |
|--------------------------------------------------------------------------|
| (5) Connect CI or an agent       [Set up CI] [Connect an agent…]         |
+--------------------------------------------------------------------------+
```

One bordered Panel filling the page's content box, a row per step: a
24px numbered mark (`border` ring; `ok` check when done; the current step's
number in `foreground`), the step's title (`type-subheading`) and one
sentence (`type-prose`, 72ch), and the step's controls under it for the
current step or its one action at the row's end for the others. Done steps
collapse to their title and what did it ("Uptime check on example.com,
made by you"). Nothing is centred; the H1, the Panel and the rows share the
start edge.

**The steps**, each with what makes it done (all read on the server):

1. **Monitor something.** Done when the project has a check or a suite
   run.
   - *Paste an address*: QuickStart as today (and its copy fixed, bug 2).
   - *From code*: install the CLI, `ferricheck login --url <origin>`, a
     `ferricheck.toml` naming this project with one HTTP check, `ferricheck
     test`, `ferricheck deploy`; each a CodeBlock with the reader's values.
   - *With an agent*: the Connect an agent setup for the client chosen (the
     same `setups()`), and a prompt to paste, with the project's real
     values: "Using the ferricheck MCP server, add an uptime check for
     https://example.com to project storefront in acme. Run it once with
     test_check and save it with create_check when it passes."
   - Under the tabs, one line: New check, Record a journey, Write one with
     AI, as links (they wrapped as buttons, bug 3).
2. **Watch it run.** Done when a run in the project passed.
   - Before step 1: "Waiting for step 1", `faint`.
   - After: the newest check's first run, live from the event stream, as
     one InlineAlert: `info` "Waiting for the first run from Frankfurt"
     with an Elapsed; `ok` "Passed in 238 ms from Frankfurt" with Open
     run; `bad` with the run's Verdict sentence ("Connection refused by
     example.com:443") and Open run and Edit check. A failed first run
     leaves the step open.
   - When the check's location has no runner online (its status reads
     Offline or Never connected), the step says so in place of Waiting
     and links to Locations. Nothing waits silently; no polling, no
     animation (DESIGN.md Motion).
3. **Hear when it fails.** Done when the organization has a channel or the
   project or organization a route of its own. Until then the fallback
   emails the owners and admins (`PlanTarget::Admins`), which the sentence
   says with the reader's address. Add a channel… opens New channel in
   place; Send a test alert once one exists.
4. **Invite your team.** Done when the organization has another member or
   a pending invitation. Invite member… opens the Invite a member dialog
   in place with this project ticked as a membership.
5. **Connect CI or an agent.** Done when the project has a trust policy, a
   suite run, a check a deploy manages, or an audit entry made by an API
   key, a CI token or an agent. Set up CI opens that page; Connect an
   agent… the dialog; a link reads "Or deploy from code" to the docs'
   monitoring-as-code guide.

**Rights decide the steps, not roles.** A step the person cannot act on is
left out: 1 and 2 need `checks.edit` in the project, 3 the organization's
`channels.edit` or the project's `alerts.edit`, 4 `members.manage`, 5
nothing (anyone connects their own agent; Set up CI says who adds trust
policies). With no step left for the person, there is no guide: a viewer
reads the overview, never a checklist they cannot act on. The existing
"only its members can add checks" EmptyState stays for them.

**With checks in the project** and steps left, the overview is the normal
dashboard with the guide as one Section after the status summary (status
stays first, Principle 1 of DESIGN.md): "Set up Storefront", its actions
"2 steps left" and Dismiss, holding only the steps not done, one 44px row
each. When every step is done the Section is gone for everyone; there is
no "all done" page.

**Dismissed** is the only stored fact: per person and project, so one
admin's dismissal does not hide it from another. Dismiss is a ghost `sm`
button, a toast confirms ("Setup guide hidden. Reopen it from Find."),
and Find offers "Set up Storefront" while any step is left, which reopens
it. Leaving the page mid-step loses nothing, because nothing but the
dismissal is stored.

Rejected for the guide's home:

- **A sidebar entry with a progress ring** (Sentry's "Onboarding"): the
  sidebar never changes shape and must fit at 1280 by 720 with 4px to
  spare (DESIGN.md), and a ring is decoration that competes with status.
- **A page of its own** (`/get-started`): a second home for the empty
  project's first action, which the overview already is.
- **Stored ticks per step** (Linear's checklist as walked through by
  others; nothing official was found): a step ticked in the browser and
  undone by an agent would lie. Sentry derives its tasks on the server;
  so do we, and we push changes over the event stream instead of polling
  every second.
- **A product tour**: nothing in the research shows one earning its place,
  and Linear's onboarding is criticised for steps that add nothing.

### 4. Invited members

- The invitation email names the inviter, the organization, the role with
  its article and the projects it carries (bug 7).
- Sign-up from the invitation shows the address read-only (bug 6).
- Accepting lands on the one project the invitation named, or the Projects
  page when it named none or several (bug 8). `landing()` gains the same
  rule for a person whose reach is one project.
- They see the project's guide only by the rules above: in a set-up
  project, nothing; in an empty one where they may edit checks, steps 1,
  2 and 5. They never see "Invite your team" unless they manage members.
- No organization-level wizard and no tour; Vercel's lesson is that an
  invitee should join, not start over.

### 5. From code and from agents

- **CLI.** `ferricheck login --url <origin>` already names the server and
  organization; `ferricheck projects list` the project. New: `ferricheck
  init [--project <slug>] [--url <address>]` writes a `ferricheck.toml`
  naming the project with one HTTP check (and the address asked for when
  none is given and stdin is a terminal), refuses to overwrite one, and
  prints the next two commands (`ferricheck test`, `ferricheck deploy`).
  Checkly's `init` and Sentry's wizard show the value of a scaffold that
  runs as written. Rejected: a template repository (one more thing to keep
  current, and it cannot know the project's slug).
- **Agents.** The MCP tool `get_project` answers `setup`, the same steps
  with `done`, so an agent told "set ferricheck up" can see what is left
  and say so. `ferricheck skills` keeps its "First five minutes" and links
  to the docs' agent guides.
- **API.** `GET /orgs/{org}/projects/{project}/setup` answers `{ steps:
  [{ key, done, by?, at? }], dismissedAt }` with the steps the caller may
  act on; `PUT` and `DELETE .../setup/dismissal` dismiss and reopen. The
  web invalidates it on the events that already announce those writes
  (checks, runs, suite runs, members and invitations, channels, routes,
  trust policies), never on a timer.
- **CLI distribution** is a precondition of every code path here; see
  Questions.

### Schema

`setup_dismissals (user_id, project_id, dismissed_at)`, primary key on the
pair, foreign keys cascading from both. Nothing else is stored: steps are
`EXISTS` queries over checks, runs, suite runs, channels, routes,
memberships, invitations, trust policies, deploy keys and the audit log's
actor columns, one statement for the five.

## The documentation site

### Where and what

`/docs` in the existing web app, public, server-rendered, prerendered at
build. It is the documentation of the build that serves it: every install,
hosted or self-hosted, serves docs that match its own API, CLI and MCP
tools, and its own origin in every snippet.

### Information architecture

Six sections, each a group in the docs sidebar:

1. **Get started**: Introduction (what ferricheck is, in one page), Quickstart
   (browser), Quickstart from code, Quickstart with an agent, Concepts
   (organizations, projects, checks and runs, locations, incidents, roles).
2. **Monitor**: Checks (one page per kind: HTTP, Multistep API, Heartbeat,
   Browser, Performance, Accessibility, TCP, DNS, SSL), Writing browser
   checks (from `scripting.md`), Recording a journey, AI drafts, Variables,
   secrets and environments, Secret stores, Locations and private
   locations, Tunnels, Browser sessions, Visual comparisons.
3. **Respond**: Alerts (routes, channels, escalation policies, on call,
   deliveries), Incidents, Status pages, Maintenance windows, Reports.
4. **Automate**: Monitoring as code (`ferricheck.toml`), Testing checks
   before deploying, Checks in CI (`trigger`), Test suites in CI
   (`ferricheck run`), CI without API keys (trust policies per provider),
   Visual baselines in CI, Agents and MCP (setup per client, scopes, the
   agent policy), Scripting and JSON output (exit codes, idempotency,
   confirmation).
5. **Administer**: Members and roles, Project access, API keys and scopes,
   Single sign-on, SCIM, Two-factor authentication, Audit log, Data
   controls, Usage and billing.
6. **Reference**: generated, CLI (a page per command), API (a page per
   operation, grouped by tag), MCP tools (one page, grouped) and
   `ferricheck.toml` (from the `DeployRequest` schema); written, the check
   API for scripts, error codes and rate limits.

Self-hosting (installing, configuration, runners and sandboxes, backups,
upgrades, key rotation, platform alerts) is a seventh group if it is
public; see Questions. `OPERATING.md` is split by audience as its user
sections move into guides, and keeps only what operators read.

### URLs

- `/docs` the landing: the three quickstarts as line tabs (In the browser,
  From code, With an agent), the agent's one-line setup (`llms.txt` and
  the MCP endpoint), then the six groups as lists of their pages. Vercel,
  Stripe, Checkly, Linear and Sentry all lead with agents now.
- `/docs/<group>/<page>` for guides (`/docs/monitor/browser-checks`,
  `/docs/automate/test-suites`).
- `/docs/cli/<command>[/<subcommand>]` (`/docs/cli/deploy`,
  `/docs/cli/projects/create`), a page per command as Vercel and Checkly
  do: usage, options (each a row: flag, value, default, env), examples,
  related commands; the global options on `/docs/cli`. Stripe's single
  long CLI page is what not to copy.
- `/docs/api/<tag>/<operation>` (`/docs/api/checks/create-a-check`, the
  slug made from the operation's title), a page
  per operation as Vercel, Checkly, Sentry and Better Stack do: method
  and path, the scope it needs (Sentry shows scopes), parameters, the body
  with nested properties behind "Show 12 properties", responses per status,
  and a curl example; `/docs/api/<tag>` lists the tag's operations. No
  try-it panel: only Checkly has one, and a write from a docs page with a
  real key is a footgun.
- `/docs/mcp`: the endpoint first, setup per client (one-click links for
  Cursor and VS Code where they exist), sign-in and API keys, the agent
  policy, then every tool grouped by area with its scope and the API
  operation it calls.
- `/docs/reference/ferricheck-toml` and the other references.
- `/docs/<path>.md`, and the page itself under `Accept: text/markdown`, is
  the page as Markdown; `/docs/llms.txt` lists every page with its summary
  and `/docs/llms-full.txt` holds all of it. Five of the six sites read
  publish both; Better Stack publishes neither.
- `/api/docs` redirects to `/docs/api` (bug 1); `/api/openapi.json` stays.
- `docs` and `go` join the reserved organization slugs (bug 12).

### Layout

Same tokens and components; its own shell, since it is public and has no
organization:

```
+---------------------------------------------------------------------------+
| ferricheck Docs   Get started  Monitor  Respond  Automate  ...  [Search ⌘K] [Open app] |
+--------------+------------------------------------------+------------------+
| Get started  | Monitor / Checks                         | On this page     |
|  Introduction| Browser checks                    [Copy] |  Two styles      |
|  Quickstart  | One sentence on what this page is for.   |  How it runs     |
|  ...         | prose at 72ch .........                  |                  |
| Monitor      | [code block filling the column        ]  |                  |
|  Checks      |                                          |                  |
+--------------+------------------------------------------+------------------+
```

- Top bar 56px (the app's height): the brand and "Docs", the six groups,
  Search (⌘K, `/`), and Open app (Sign in when signed out). Below `md` the
  groups move into the sidebar sheet.
- Sidebar 240px on `sunken`, the app sidebar's item style: the current
  group's pages, two levels at most, the current page `accent`.
- Main column from 32px after the sidebar to 32px before the window's edge,
  never capped or centred, as every app page. The H1 sits at its start.
  Prose (`type-prose` at 14/22) keeps 72ch; code blocks, tables, callouts
  and reference panes fill the column. "On this page" is a 200px column at
  the end edge from `xl`, sticky under the top bar, current heading marked
  as the section index of the check form marks it.
- Measured on today's tokens at 1280 by 800: the content box is x 272 to
  1248 (976px); 72ch of Geist at 14px is 668px; with the 200px index and a
  48px gap the article column is 728px, so prose and code nearly align.
  At 2560: the box is 2256px, the article column 2008px, prose still 668px.
- Reference pages use the width: from `2xl` an operation or command is two
  panes, the description and parameters at the measure on the start side,
  its request and response (or usage and examples) in a sticky pane filling
  the rest. Below `2xl` the examples follow the parameters.
- Breadcrumbs at the start of the article (group, page), the H1 equal to
  the last crumb; Previous and Next at the foot; "Copy page" (Markdown) as
  the header's one outline action, with View as Markdown in its overflow.
  Vercel's 40-group sidebar is the warning: six groups, two levels.

### Navigation and search

- The nav is one declaration, `web/src/docs/nav.ts` (as `navigation.ts` is
  for the app): groups, pages, their files and titles. The content build
  refuses a file without an entry and an entry without a file, and
  `DocsPath`, the union of its paths, types every link from the product.
- Search is a modal opened by Search, ⌘K or `/`, the app's command menu
  component: pages, headings, CLI commands, API operations and MCP tools,
  from an index built with the content and loaded when the modal first
  opens. Inside the app, Find adds a "Documentation" group searching the
  same index, so ⌘K answers "how do I" without leaving. The index is a
  static file of the build (MiniSearch, which installs nothing else), not a
  hosted service: Vercel's Upstash and Sentry's and Better Stack's Algolia
  would not reach a self-hosted install's docs, which must match its
  version. No "Ask AI" panel in this work: AI is optional per install
  (`ANTHROPIC_API_KEY`), and `llms.txt` and the Markdown pages already
  serve the reader's own agent.
- Versioning: none to choose. Each build serves its own docs, so a
  self-hosted install never reads about a flag it lacks; the API is `v1`,
  and a changelog page records what changed.

### Links between product and docs

- **Product to docs**: `DocsLink` (`to: DocsPath`, optional heading
  anchor) in empty states, PageHeader and SettingsCard descriptions ("How
  routes work"), the setup guide's steps, and the user menu, where
  Documentation replaces API reference. One link per surface, at the end
  of its sentence, in `text-link`; never a help icon.
- **Docs to product**: `/go/to?path=/[org]/[project]/checks/new` fills the
  placeholders from the reader's last organization and the project they
  opened last in it (`project_visits`), asks which when they have none
  open, and signs them in first when needed (`?redirect=`), as Vercel's
  `/d?to=` and Sentry's `orgredirect` do. The content tag
  `{% app "/[org]/[project]/checks/new" %}Open New check{% /app %}` builds
  it, checked against the route tree at build.
- **The reader's values**: a snippet's `{% var "origin" %}`, `org`,
  `project` render as `https://ferricheck.example.com`, `acme` and
  `storefront` in the prerendered HTML, and after hydration as the page's
  own origin and, signed in, the last organization and project, the swap
  touching only those text nodes (as `Timestamp` does). Signed in, the
  docs top bar shows "Examples for Acme / Storefront" as a ghost button
  opening the project switcher's list, as Sentry's example-org dropdown
  does. Keys are never put in a page; snippets read them from the
  environment (Stripe's inline keys are rejected: a key shown in a page
  is a key in screenshots and caches).

### Content pipeline

- **Format: Markdoc**, `.md` files under `web/src/docs/content/`, one per
  page, with front matter (title, summary). Markdoc is Markdown with tags
  (`{% callout %}`, `{% tabs %}`, `{% steps %}`, `{% app %}`, `{% var %}`,
  `{% api %}`) whose names and attributes are declared in a schema and
  validated at build, rendered to the design system's React components.
- **Build**: a Vite plugin (`web/src/docs/plugin.ts`) parses and validates
  every page, the nav, and the generated references, and fails the build on
  any error with file and line. It emits a module per page (the render tree,
  its headings, its Markdown), one per API tag and CLI command, the nav,
  and the search index; routes load their page's module, so no page ships
  another's content and the 1.15 MB OpenAPI document never reaches a
  browser. Dev reloads a page on save.
- **Checks on prose**, the rule `skills.rs` already applies to its own
  text. Every `ferricheck ...` in a code span or shell block names a
  command and flags the CLI reference holds. Every snake_case code span
  names an MCP tool or argument, every `{% api %}` an operation id, every
  `/docs/` link a page and heading, and every `{% app %}` a route. A
  renamed flag fails the web build, not a reader.
- **Highlighting**: the existing Lezer highlighter (`code/highlight.tsx`),
  server-rendered, with TOML, shell and YAML added from
  `@codemirror/legacy-modes`; no second highlighter.
- **SSR and caching**: every docs page is rendered on the server per
  request from its compiled module, which is in memory once loaded, and
  answered with `Cache-Control: public, max-age=300,
  stale-while-revalidate=86400` and `Vary: Accept`; the reader's values
  arrive after hydration, so one HTML serves everyone. Prerendering at
  build was the plan and is dropped: the web server refuses to start
  without `FERRICHECK_API_URL` (`require-api-target.ts`), which a build
  that crawls itself would have to fake, and rendering a page from an
  in-memory tree costs less than the request's network hop: Concepts
  (60 KB of HTML) answers its first byte in 2.3 ms at the median of ten
  requests on the scratch stack.

Rejected:

- **MDX**: arbitrary JSX in content cannot be validated before it renders,
  the files are not type-checked, a Markdown copy for agents needs the JSX
  stripped, and `@mdx-js/rollup` installs 118 packages (counted in a clean
  directory) into the build and `bun audit`. `@markdoc/markdoc` installs
  one, itself, and was built by Stripe for exactly this (their docs run on
  it).
- **Plain Markdown with a renderer at request time**: no build-time
  validation, and every request parses.
- **Pages written as TSX**: every paragraph becomes code review in JSX, and
  there is no Markdown for agents.
- **A separate docs app or a hosted product (Mintlify, Docusaurus)**: a
  second design system, a second deploy, and docs that do not match each
  install's version.

### Generated references

The owner's rule: generated from source, at build, with a check that fails
when stale, never edited by hand.

- **CLI and MCP**: one walker, `crates/ferricheck/src/reference.rs`, reads
  `Cli::command()` and `mcp::tools()` into one serde type. A command has
  its path, about, usage, examples (`after_help`), subcommands and
  arguments, each argument its names, value name, help, possible values,
  default, env, and whether it is required, repeated or global. A tool has
  its name, description, hints, input and output schemas, the API route it
  calls (`TOOL_ROUTES`) and the scope that route needs
  (`scopes::for_route`).
  `skills.rs` renders its Markdown from the same type, so the two cannot
  disagree. A hidden `ferricheck reference` prints it, and `just
  reference` writes `web/src/docs/reference/cli.json` and `mcp.json`
  through a temporary file, as `just openapi` does.
- **API**: from `web/src/api/openapi.json`, already generated and checked.
  The server's document gains what a reference needs, fixed at its source:
  every operation's `security` with its scope from `scopes::for_route`, a
  short title as the doc comment's first line and the description after
  it, and web-only routes (session-only `auth`, `oauth/requests`) marked
  `x-ferricheck-internal` and left out of the reference. A server test
  fails on an operation without a title, or a public one without a scope.
- **`ferricheck.toml`**: from the `DeployRequest` schema in the same
  document.
- **Built so far** (phase 3): every operation's doc comment opens with a
  title; `api/document.rs` adds the scope from `scopes::for_route` and marks
  web-only routes, and its tests fail on an operation without a title or
  a published one without a scope (346 of 401 operations are published).
  `reference.rs` feeds `skills` too, which now counts `keys` among the
  commands that run ferricheck rather than drive it. The deploy file's
  schema is derived in `deploy.rs` beside the code that reads the file,
  with a test that its `$defs` hold every schema it names. The web build
  checks every `ferricheck ...` command line and flag and every tool-shaped
  name in the prose against the references. Building the web app went from
  2.2 s and 1.4 s (client, server) to 3.3 s and 2.7 s; the search index is
  a 280 KB chunk loaded when search first opens.
- **Freshness**: CI's "The API document and its types are current" step
  also runs `just reference` and diffs `web/src/docs/reference`; the web
  build validates prose against all three. `just generate` runs `openapi`,
  `bun run api` and `reference` together.

## Tests

Each part is proven end to end on the real stack (`web/e2e`), with a
negative control for each fix.

Onboarding (`web/e2e/onboarding.test.ts`):

1. Password sign-up asks for no organization and lands on `/onboarding`;
   the one screen creates the organization and project in one request and
   lands on the overview's guide. A taken project slug is refused on its
   field and leaves no organization behind.
2. A GitHub sign-up through the fake GitHub the server e2e already has
   (`tests/e2e.rs`, `fake_github`) makes no organization, and a person
   with none lands on `/onboarding` (a web spec on `landing`).
3. Paste an address: step 2 shows Waiting, then Passed with the location
   and duration, from the event stream with no reload; an unreachable
   address shows the failure's sentence and keeps the step open.
4. A check made with an API key (not the web) completes step 1 on an open
   overview, live.
5. Invite member from step 4 opens the dialog with the project ticked;
   sending completes the step. The invitee's email names inviter and
   project; their sign-up shows the address read-only; they land on the
   project; as a member they see no step 4.
6. Dismiss hides the guide for this person across a reload, not for
   another admin; Find's "Set up Storefront" reopens it.
7. A viewer of an empty project sees no guide.
8. Every step done: no Section, no Find entry.
9. The agent tab's prompt and the code tab's snippets carry the page's
   origin, the organization and the project.
10. `navigation.test.ts` measures the guide page at 1280 and 2560;
    nothing wraps at 1280; no overflow at 390; light and dark.
11. Every top-level static segment of the route tree (`docs`, `device`,
    `account`, …) is refused as an organization slug, named and derived.

Docs (`web/e2e/docs.test.ts`):

1. Every page in `nav.ts` answers 200 signed out with its H1 in the
   server's HTML (a request without JavaScript), and with no request to
   `/api/v1/me` refused.
2. A crawl of every docs page finds no broken internal link or anchor.
3. Search: ⌘K, "deploy" finds the deploy command and the monitoring as
   code guide; arrows and Enter open one.
4. The deploy command's page lists every flag `cli.json` holds; the
   checks tag every operation with its scope; the MCP page every tool.
5. Signed in, a snippet shows the reader's organization and project after
   hydration, without a hydration warning; signed out, the defaults.
6. `/docs/<page>.md` answers Markdown; `llms.txt` lists every page.
7. `/go/to?path=/[org]/[project]/checks/new` lands on New check in the
   last project; signed out it signs in first and comes back.
8. `/api/docs` redirects to `/docs/api`.
9. Docs pages measured at 1280 and 2560, light and dark; no overflow at
   390.

Server and build:

- `reference.rs`: the JSON is what the CLI and tools are (a command, a
  flag and a tool added in the test appear); `skills` renders from it.
- `api::openapi`: every operation has a title, every public one a scope;
  internal routes are marked.
- The docs plugin, as a `bun` script in CI: a page naming a missing flag,
  tool, operation, route or page fails with its file and line.
- `ferricheck init`: writes a file `deploy --dry-run` accepts, refuses to
  overwrite.
- `setup`: each step's `done` against fixtures, and rights leaving steps
  out (Rust, in the server's integration tests).

## Phases

1. **Research and design** (this document).
2. **Docs foundation**: reserved organization slugs first (bug 12), then
   the Markdoc pipeline and its validation, the docs
   shell and layout, search, `/docs/<page>.md` and `llms.txt`, the four Get
   started pages, `/api/docs` redirected.
3. **Generated references**: `reference.rs` with `skills` moved onto it,
   the OpenAPI titles, scopes and internal marks, the CLI, API, MCP and
   `ferricheck.toml` references, freshness in CI.
4. **First run**: account-only sign-up, the one onboarding screen and its
   request, the setup guide and its API, invitation fixes, landing,
   `ferricheck init`, `get_project`'s setup, Find, and the bugs above.
5. **Guides and links**: the remaining guides from `OPERATING.md` and
   `scripting.md`, `DocsLink` across empty states and settings,
   `/go/to`, the reader's values.

Docs come first because the guide's steps link into them; each phase ends
with the full gate.

## Built, and what changed from the design

- **Phase 4.** Sign-up makes an account; `POST /orgs` takes `project` and
  makes both in one transaction, a refused project naming
  `project.name` or `project.slug` (`ApiError::within`). `/onboarding` is
  one screen in `AuthFrame`, which now also holds the consent and device
  screens, so no route sets a width. The guide is `api/setup.rs` (one
  statement over what exists, `setup_dismissals` for the rest),
  `setup-guide.tsx`, Find's "Set up Storefront", and live updates from the
  events that already announce each write.
- **The guide is the page until the first run, not until the first
  check.** Once a check exists the dashboard has something true to say
  only after a run; a project whose checks have run but never passed is
  failing, which the dashboard's status says first, with Watch it run in
  the steps left showing the failure. A first pass therefore turns the
  page into the dashboard, whose status line ("All 1 check passing") is
  the green the person waited for.
- **Viewers get no step.** "Connect CI or an agent" needs `checks.edit`
  too: a viewer's agent or pipeline could change nothing, and the design's
  rule (no checklist a person cannot act on) wins over listing it.
- **Add a channel and Invite member open their own pages' dialogs**
  (`?create=true`, and `project` ticking the project in the invite
  dialog) rather than a second copy of each dialog on the overview: one
  home per action.
- **Agents read the guide with `get_project_setup`**, a tool of its own
  over `GET .../setup`, rather than a field on `get_project`: every tool is
  one API operation, which the docs and the scope table rely on.
- **Invitations.** The lookup answers the invited address and the
  projects (by slug and name, no ids); the sign-up shows the address read
  only, and accepting an invitation to one project lands in it. The email
  names the inviter, the role with its article and the projects. The
  general rule for `landing()` was dropped: an owner with one project
  would lose the Projects page.
- **The CLI.** `ferricheck init` writes the file and never replaces one.
  Every control plane serves `/install.sh` for its own version (from
  `FERRICHECK_RELEASES_URL`, the GitHub releases by default), which
  verifies the asset's `.sha256` before installing; `release.yml` builds
  macOS and Linux on arm64 and amd64 on a version tag with `just
  release-cli`, refusing a tag that is not the workspace's version. Set up
  CI's jobs, Connect an agent's CLI tab and the docs install it; jobs
  install ferridriver with its own installer. Homebrew is later.

- **Phase 5.** The user sections of `OPERATING.md` became guides under
  Monitor, Respond, Automate and Administer, its operator sections the
  Self-hosting group, and `scripting.md` the Browser checks guide; both
  files are gone, so the docs content is the one source and every
  comment, chart value and compose file that named a section now names
  its page. Checks, Recording and AI drafts, Alerts, Incidents,
  Maintenance windows, Reports and Members and roles were written new.
  The build checked every command line and flag the moved text names
  against the CLI and found none stale. `DocsLink` (typed by `nav.ts`)
  links section pages, Set up CI, API keys and Connect an agent to their
  guides; `{% app %}` and `/go/to` link the guides into the product,
  checked against the route tree; Find searches the docs.

## Questions for the owner

1. **How is the CLI installed?** Nothing outside this repository can get
   `ferricheck` today, and every code path, CI job and agent setup assumes
   it. Recommended: binaries for macOS and Linux (arm64, x86_64) on each
   GitHub release, an install script, and a Homebrew tap; CI jobs then use
   the script. This needs a release decision (and a home for the script).
2. **Are the self-hosting docs public?** Recommended yes, as their own
   group: the Helm chart and compose file are in the repository, and an
   operator's questions are the same as a customer's.
3. **Docs at very wide windows.** Following the app's rule, prose keeps
   72ch and the column fills to the "On this page" index at the end edge,
   so at 2560 a prose-only page has a wide empty band beside its text.
   The alternative is a capped, centred docs column (Stripe's and
   Vercel's). Recommended: the app's rule, with references in two panes,
   confirmed on screenshots in phase 2.
