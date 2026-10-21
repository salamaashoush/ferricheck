# Platform research and plan

The design-system pass (`../DESIGN.md`) fixed how the app looks. This one is
about what it does: how a check is written, what it can express, how many
checks are controlled at once, and how all of it is automated. Four reports
sit beside this file:

- `monitoring-vendors.md`: Checkly, Datadog, Catchpoint, Grafana, Better
  Stack, New Relic, Elastic, Pingdom, Uptime Kuma, Site24x7.
- `testing-and-ai-browsers.md`: BrowserStack, LambdaTest, Browser Use,
  Browserbase and Stagehand, Ghost Inspector, Octomind, QA Wolf, Playwright
  tooling, Cypress Cloud, Reflect, mabl; editor and highlighter choice.
- `audit.md`: every route, endpoint, executor and the MCP server, with the
  bugs and gaps found.
- `ferridriver.md`: what ferridriver can do, what ferricheck uses of it, and
  what ferridriver should add.

## What the research says

**Authoring is where ferricheck is weakest.** Every vendor edits scripts in a
real editor with type completion and `{{variable}}` completion, and every
vendor runs an unsaved definition on real infrastructure with the full result
inline. ferricheck edits scripts in a `<textarea>`, highlights nothing
anywhere, and its "Try it" panel shows a status and the assertions. Checkly
gives the editor the whole page and moves settings into a drawer; Grafana
uses one sectioned form for every check type; Datadog turns a test response
into starter assertions.

**The editor is CodeMirror 6.** Its themes take CSS variables, so one theme
follows the design tokens in light and dark; it renders on the server and on
phones; the base is about 120 KB gzipped. Monaco needs hex themes, is global
to the page, ships a 4.7 MB TypeScript worker and does not support mobile.
Read-only code uses the same Lezer highlighter, so the run page and the
editor match. Type completion comes from `ferridriver ext types`, which
writes the declarations matching the binary.

**AI ends as code.** Stagehand's cache, Browser Use skills, Cypress's
`cy.prompt` export and Playwright's planner and healer agents all converge
on an LLM that writes and repairs a script, never one in the scheduled run.
That is ferricheck's model already. Repairs are proposed as a diff against
the saved intent, never applied silently, and assertions are never healed.

**Control means acting on many checks.** Table stakes across every vendor:
bulk pause, resume, tag and delete; groups or tags with shared settings;
variables scoped global, group and check; partial updates; version history
with diff and restore.

**Automation means CI.** Checkly's CLI (`test`, `deploy`, `trigger`,
`import`) is the reference: run checks by tag after a deploy and fail the
build on failure; export what the UI built back into code. Terraform
providers are table stakes for the large vendors. MCP servers (Checkly,
Catchpoint) are becoming expected; ferricheck's exists but an agent cannot
finish a basic task with it.

**Noise control is behind.** Retries with a delay and from another location,
alerting on how many locations fail, round-robin scheduling, a degraded
state that can open its own alert, and recurring maintenance windows scoped
by tag.

**ferricheck uses little of ferridriver.** The runner passes the browser
name, a timeout and the trace setting. ferridriver already supports device
presets, viewport, locale, timezone, geolocation, permissions, extra
headers, HTTP credentials, `storageState`, `baseURL`, retries that mark a
test flaky, accessibility and page-quality audits, and Web Vitals.

## Plan

Each step lands on `main` on its own and leaves the app working.

1. **Editor and highlighting.** A shared `CodeEditor` (CodeMirror 6, themed
   from the tokens) and a static `Code` highlighter. Browser script, HTTP
   body, every `<pre>` of code or JSON on the run, draft and check pages.
   Completion for `{{SECRET}}` names and for the ferridriver test API.
2. **Check form correctness.** Capture policy editable and preserved; body
   cleared for bodiless methods; trial polling ends on every terminal state;
   trials at an offline location expire; unknown secret names rejected;
   `version` sent and checked on update; server errors on their field; an
   unsaved-changes guard; AI repairs shown as a diff before they apply.
3. **Authoring loop.** The browser check editor becomes editor plus results,
   with settings in sections beside or below. "Run test" shows the same
   evidence as a run page (steps, frames, network, console, trace) and runs
   from every selected location. HTTP results offer assertions built from
   the response.
4. **Browser options from ferridriver.** Device, viewport, locale, timezone,
   geolocation, extra headers, HTTP credentials, base URL, and ferridriver
   retries so flaky passes are recorded as flaky.
5. **Control.** `PATCH` on checks, bulk endpoints (pause, resume, tag, run,
   delete), row selection in the checks table, duplicate, definition history
   with diff and restore.
6. **Automation.** A run-by-tag endpoint that CI can wait on; CLI commands
   `test`, `trigger`, `export`; export to the `deploy` format; MCP parity
   (list projects and locations, test an unsaved check, poll a job, update,
   pause, mute, resolve, typed schemas).
7. **Noise control.** Retry delay and retry from another location, location
   quorum, round-robin scheduling.
8. **Check types.** DNS, SSL certificate, multistep API with variables
   carried between steps.
9. **ferridriver.** A streaming JSONL reporter so a running check can be
   watched live; network and CPU throttling as an API; a recorder that
   attaches to a headless remote browser and emits test files.
