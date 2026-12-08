---
summary: Remote browsers on a location's runners, for people, CI and agents, with replays and recordings.
---

A session is a headless browser kept on one of the organization's runners
for someone elsewhere to drive. It offers one endpoint, its kind:

- `ferridriver`: the live view in the web app, and with the recorder on, a
  recording (below).
- `cdp`: a Chrome DevTools Protocol WebSocket for Playwright-compatible
  clients, `ferridriver test --connect` and agent frameworks.
- `mcp`: ferridriver's MCP server for that browser, over streamable HTTP.

## Browsers

A session runs Chromium unless it asks for `firefox`, `webkit` or `lightpanda`
(`browser` in the API, `--browser` on `ferricheck session open`, `browser`
on the MCP tool, **Browser** in the dialog). A Firefox or WebKit session is
a live view, a recording or an `mcp` session, and does what a Chromium one
does: ferridriver's tools drive it, the live view shows its tabs, switches
between them, drives the page shown and offers a dropdown's options, a
recording records what is done there, it starts from a storage state or a
profile and saves its sign-in, it leaves through a proxy or a tunnel, and its
replay keeps the frames, the pages, their console and their requests. Lightpanda
runs headless with Screencast display mode. A `cdp` session runs Chromium, the
engine that serves the Chrome DevTools Protocol, and so does the agent's. A
phone's device opens on Chromium or WebKit. A session goes to a runner at the
location that has the browser it asks for; the job image carries Chromium,
Firefox, WebKit and Lightpanda.

Each session holds one of the runner's browser slots
(`FERRICHECK_RUNNER_BROWSERS`) while it is open. It is wanted now or not at
all: a request is answered `429` with `Retry-After` when the organization has
as many sessions open as its plan allows (2 on Free, 10 on Pro, 30 on Team,
200 on Enterprise; the code is `quota_exceeded`), or when no runner at the location
has a browser free within five seconds (`no_capacity`). One a runner does not
start within 30 seconds ends as `no_runner`. Nothing waits in the queue for
minutes.

A session ends when it is ended (`POST .../sessions/{id}/end`, End session
on its page, `end_session`, or `ferricheck session end`), after its idle
timeout with no client connected and nothing sent to it
(`FERRICHECK_RECORDING_IDLE_SECONDS`, 300, unless it asks for another, which
must be under its time limit), or at its time limit (an hour by default, at
most 1, 2, 4 or 12 hours by plan; recordings
`FERRICHECK_RECORDING_MAX_MINUTES`). A connected CDP client keeps it from
going idle; `POST .../sessions/{id}/keepalive` (Keep alive) does too,
between connections, and `POST .../sessions/{id}/extend` (Extend) raises the
time limit within the plan's. Labels given at open (`--label ci_run=1234`,
`labels` in the API) let a CI run find its sessions
(`GET .../sessions?label=ci_run=1234`) and end them together
(`POST .../sessions/end`, `ferricheck session end --all --label
ci_run=1234`); that ends only the caller's own. Ended sessions, their
replays with them, are deleted after 30 days.

New session on the Sessions page (or New agent session in the Create menu)
picks the session's mode, one of Live view, Recording, CDP and MCP, its
optional name, the location, and the Start URL it opens on. A session
nobody named is titled by the host it opened, else by its mode, who
started it and when ("CDP session by Salama, Nov 14, 3:40 PM").

The Sessions page lists open and recent sessions with who started them and
with what (a person, an API key, or an agent and its MCP client), filtered
by status, mode, location, label and Started by me. Anyone in the project
can open one and watch its live view, which follows the page opened last.
One person controls it at a time: whoever started it, or a project admin,
takes control, and an admin can take it from someone else. Control is let
go 30 seconds after its holder closes the page. CDP and MCP clients are not
arbitrated. Whoever started it and the project's admins can also extend it,
mint a connect URL and end it, and with the right to edit the project's
values, save its sign-in as a browser file. The audit log records
`session.created`, `session.control_taken`, `session.extended`,
`session.connect_url`, `session.state_saved`, `session.ended` and
`session.cancelled` (`recording.created`, `recording.stopped` and
`recording.cancelled` for recordings), and each session's own timeline,
on its page and at `GET .../sessions/{id}/timeline`, records who took
control from whom.

## Display modes

A live session's display transport (`display` in the API, **Display** in the
New session dialog) controls how the remote browser renders to the web app:

- **`auto` (default)**: Uses native Wayland (`wland`) whenever an online runner
  in the location supports `wlandr` (Chromium, Firefox or WebKit on Linux or
  Docker), and automatically falls back to browser Screencast on macOS or
  Windows runners, on Lightpanda, or on runners without `wlandr`.
- **`wayland`**: Streams the live browser through a per-session headless
  Wayland compositor (`wlandr`) to the web app's WebAssembly client over
  `/sockets/sessions/{org}/{project}/{id}/wland`, delivering full native
  rendering, high-DPI crispness and low latency. Requires an online runner at
  the location advertising `wlandr`; opening a `wayland` session is refused if
  none is available.
- **`screencast`**: Streams frames through the browser's own automation
  protocol (CDP, WebDriver BiDi or WebKit). Works on every runner and browser.

Chromium, Firefox and WebKit support Wayland (`wland`). Lightpanda is
headless-only and always uses Screencast (requesting `display: "wayland"` with
Lightpanda is refused).

When a session runs on Wayland, the active driver gets native Wayland by
default and can switch live between **Wayland** and **Screencast** from the
session toolbar without restarting the browser. Additional viewers watching the
same session stay on read-only Screencast; taking control automatically upgrades
the new driver to Wayland when available, while the previous driver returns to
read-only Screencast.

## Replays

Every session keeps a replay unless it was opened with `record: false`
(`--no-record`) or the organization turned off "Keep replays of browser
sessions" in its data controls: frames of the page at most every 500 ms and
after input, the pages each tab visited, the console and the network
without bodies. URLs, console text and header values are redacted as a
check's are: the values of a browser file the session started from and
credential headers. The frames stop at the plan's video size (50, 100, 200 or
500 MB), which a page changing continuously reaches in about 5, 10, 20 or 50
minutes, and the replay says it was cut short. They are served at
`GET .../sessions/{id}/replay`, `.../console`, `.../network` and
`.../timeline` and stored under the session's prefix in the artifact
store, deleted with it.

## Starting signed in

A session given a browser file (`browserFile`, `--browser-file`, Start
signed in) starts with that storage state's cookies and local storage.
Save sign-in as browser file on a live session's page, or
`POST .../sessions/{id}/state` with a name, reads the browser's storage
state back and keeps it sealed as the project's browser file, for checks
and later sessions to start from.

## Profiles

A profile keeps a session's sign-in for the next one. A session given a
profile (`profile`, `--profile`, Profile under More options, `profile` in
`create_session`) starts from the cookies and each origin's storage the
profile holds and, when it ends, writes back what the browser holds then,
so an agent that signed in once stays signed in from run to run. A name
the project has no profile of makes one, empty until its first session
ends. A session starts from a browser file or a profile, not both.

One session writes a profile at a time. Opening a second session that
would write a profile while another open session holds it is refused with
`409` naming that session. Opened read only (`profileReadOnly`,
`--profile-read-only`), a session starts from the profile while another
writes it and writes nothing back. Ending a session with Discard writes
nothing back either, and a session whose runner stopped calling in keeps
the profile as it was.

The Profiles tab of the Sessions page lists each project's profiles with
what they hold (cookies, origins and their hosts, never the values), the
session writing one now and when one was last saved. Anyone who may run
sessions renames, clears (forgets every cookie and origin) and deletes
them, refused while a session writes the profile; so do
`/api/v1/orgs/{org}/projects/{project}/browser-profiles`, `ferricheck
session profiles` and the `list_browser_profiles` and
`clear_browser_profile` tools. A profile is sealed with the organization's
data key like secrets and browser files, at most 1 MiB of state; a state
past it is not written back and the session's timeline says why. Plans keep
3 profiles on Free, 25 on Pro, 100 on Team and 10,000 on Enterprise. The
audit log records `browser_profile.created`, `.renamed`, `.cleared` and
`.deleted`.

## Proxies

A session can send every connection of its browser through a proxy of your
own: `proxy: { server, credentials }` in the API, `--proxy` and
`--proxy-credentials` on `ferricheck session open`, Proxy under More
options. The server is `http://host:port` (HTTP `CONNECT`) or
`socks5://host:port` (SOCKS5, the proxy resolving names). Credentials are
never written into the address: `credentials` names one of the project's
secret variables holding `user:password`, which the runner reads only into
the session's job and redacts like any secret. The API shows the server
and the secret's name, never its value. The runner dials the proxy under
its own reachability rules, so a runner that may not reach private
addresses does not dial a proxy at one. A session leaves through a tunnel
or a proxy, not both.

## Connecting

The endpoints are `/api/v1/orgs/{org}/projects/{project}/sessions/{id}/cdp` (a WebSocket) and
`.../mcp`. Each takes an API key or an MCP client's OAuth access token with
`sessions:run` as `Authorization: Bearer`, or the token of a connect URL. A
connect URL is minted when a `cdp` or `mcp` session is created and on
`POST .../sessions/{id}/connect`: it names the endpoint through the web app
(`wss://{public URL}/sockets/sessions/{org}/{project}/{id}/cdp?token=fcb_...`, or
`https://{public URL}/api/v1/orgs/{org}/projects/{project}/sessions/{id}/mcp?token=fcb_...`),
for tools that cannot send a header, such as `connectOverCDP` or a
ferridriver `connectUrl`.

- A connect URL opens that one session's one endpoint, for an hour or less
  (`ttlSeconds`), and never past the latest the session can run to. Its token is kept by its
  hash. It is a credential in a URL: keep query strings out of the access
  logs of whatever sits in front of the web app.
- A session not started yet is waited for, up to a minute, so a client may
  dial the URL as soon as the session is created.
- The runner serves every session's browser with `ferridriver browser
  serve` and, for `mcp`, `ferridriver mcp --transport http`, both on
  loopback behind tokens of their own; nothing on the runner listens beyond loopback. Each client is
  a stream on the runner's socket to the control plane, flow controlled on
  its own: a slow client slows only its own stream and nothing queues
  without bound (the web app's relay lets go of a CDP client more than
  16 MiB behind).
- MCP requests carry only `content-type`, `accept`, `mcp-session-id`,
  `mcp-protocol-version` and `last-event-id` to the session's server; the
  caller's credentials stay with the control plane.

## Remote browsers for CI

A suite can run where CI does and take its browser from a location, for
browsers or networks the CI machine lacks:

```bash
ferricheck session open --kind cdp --location eu-west > session.url &
until [ -s session.url ]; do sleep 1; done
ferridriver test --connect "$(head -1 session.url)"
kill %1
```

`session open` prints the connect URL as soon as the browser is ready, keeps
the session from going idle while it runs, and ends it when it is stopped.
When no runner has a browser free it waits as the `429` says and asks again,
with the same `Idempotency-Key`, until `--timeout`. With `--detach` it
prints and exits (`--output json` gives the session and its URL), and
`ferricheck session end <id>` ends it; `--label ci_run=$CI_RUN` on open and
`ferricheck session end --all --label ci_run=$CI_RUN` at the end of the job
clean up whatever the run left open. The key needs
`sessions:run`. In a ferridriver config, name an instance with the URL as
its `connectUrl`. Every ferridriver worker opens its own connection and each
test still gets a fresh context; the browser is shared by the suite, so
`ferricheck run` remains the faster path for large suites.

## Agents

The MCP tools `create_session`, `list_sessions`, `get_session`,
`connect_session`, `extend_session` and `end_session` open a browser and
hand the agent its connect URL, which it then uses directly: a CDP library,
or ferridriver's MCP tools on the session's `mcp` endpoint. Agents can also
drive any live `mcp` session **in-band over `/mcp`** without opening a second
connection using 9 browser session tools: `session_snapshot`,
`session_extract`, `session_run_script`, `session_run_bdd`,
`session_diagnostics`, `session_screenshot`, `session_search_page`,
`session_webmcp_tools` and `session_webmcp_call` (see
[Agents and MCP](/docs/automate/agents)). An agent's OAuth
access token is accepted at the session endpoints as well as at `/mcp`.
People can watch what the agent does on the session's page. When the agent
needs a person (a one-time code, a CAPTCHA), `request_human` shows its
instructions on the page with Done and Give up and waits, five minutes by
default and at most fifteen, for the answer; whoever may drive the session
answers.

## Recording browser checks

A recording is a session with ferridriver's recorder on (`recorder:
true`): the person who starts it is given control, drives the page in the
web app, and every click, entry and assertion becomes a step of a browser
check, on the session's Steps tab and in its `recording.spec` once it ends.
Record a journey, on New check, the project's overview or the Create menu,
opens New session in Recording mode; `GET .../sessions?recorder=true` lists
them.

- A device sets the viewport and user agent while recording; its touch
  input and pixel ratio apply when the saved check runs.

## Operating sessions

- The runner opens a WebSocket to `{FERRICHECK_URL}/runner/v1/sessions/{job}/socket`,
  through `HTTPS_PROXY` when one is set. Whatever sits in front of the web app and the control
  plane must pass WebSocket upgrades on that path, on `/sockets/...` (including
  `/sockets/sessions/{org}/{project}/{id}/wland` for Wayland display streams)
  and on the endpoints above, allow binary WebSocket frames up to 32 MiB on the
  `/wland` path, and keep an idle connection open for more than 20
  seconds; each side pings every 20.
- With more than one replica, set `FERRICHECK_INTERNAL_URL` on each to an
  address the other replicas reach it at directly, not through the load
  balancer: a client that lands on another replica than the runner's is
  relayed over `/internal/v1/sessions/{id}/...`. Those requests carry a
  token sealed with `FERRICHECK_SECRET_KEY`, good for one session and one
  purpose, but the path need not be public, so route it only between
  replicas. A replica without the address cannot relay, and the client is
  told so.
- A session gateway carries session traffic apart from the replicas, so
  deploying them drops no session's clients. Run `ferricheck-server gateway` with
  the replicas' settings and an internal address of its own, after a
  replica of the same release has migrated the database. Route
  `/api/v1/orgs/{org}/projects/{project}/sessions/{id}/cdp`, `.../mcp`,
  `.../socket` and `.../wland` and `/runner/v1/sessions/{job}/socket` to it, set
  `FERRICHECK_SESSION_URL` on every replica to where those paths reach it
  from outside, and `FERRICHECK_GATEWAY_URL` on the web app to its address.
  Connect URLs then name the gateway and runners open their sockets there.
  Without one, each replica carries its own sessions.
- The starting URL is held to `FERRICHECK_ALLOW_PRIVATE_TARGETS` like a
  check's. Once the browser is open, whoever drives it can go wherever the
  runner's network reaches, as a browser check's script can, unless the
  runner has `FERRICHECK_EGRESS_PROXY` set or the session goes through a
  tunnel, whose allowlist then decides.
- What is typed into a session reaches the page as typed, passwords
  included, and a recording keeps it in the spec. Replace such values with
  `process.env.NAME` and a secret before saving the check, and do not type
  secrets into a session others can watch.
- A runner killed mid-session takes its browser and MCP server with it:
  each is watched by a small shell process reading a pipe the runner holds,
  which ends it when the pipe closes. The control plane ends the session
  (`runner_lost`) once the runner stops calling in. A sandboxed session's
  container already ends with the runner.
