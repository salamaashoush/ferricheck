---
summary: How a browser check runs, the two styles a script is written in, and the check API it can call.
---

A browser check's script is written in one of two styles, and every
script, whichever its style, has the same `check` API in scope. This page
says what each is, how a run treats it, and why it is built the way it is.

## Two styles

A **plain script** is the journey alone, as someone pastes it from a
recorder, a colleague or another tool:

```ts
await page.goto("https://shop.example.com/");
await page.getByRole("link", { name: "Sign in" }).click();
await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
```

`page`, `context`, `browser`, `request`, `expect` and `test` are in scope,
top-level `await` works, and `import` works too. The script is one test of
the run, titled `check`, and every browser call is a step of its own on the
run page, numbered by the line it was written on. `test.step('name', ...)`
groups calls under a name, with the group's timing.

A **test file** is a ferridriver spec, unchanged from what Playwright runs:

```ts
import { test, expect } from "@ferridriver/test";

test("signs in", async ({ page }) => {
  await page.goto("https://shop.example.com/");
  await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
});
```

Each `test()` is a test of the run with a result of its own, as a suite's
are. Calls outside any `test.step` are gathered under the test's title.

### The style is stored, not guessed

`config.style` is `script` or `test`, and absent means `test`, which every
check saved before plain scripts is. Guessing the style from the text
would need a JavaScript parser at save time and still be wrong for real
cases: a plain script that mentions `test(` in a string or a comment, a
test file whose `test` comes from a `test.extend()` under another name, a
script that imports helpers from `@ferridriver/test`. A stored field is the
one answer the API, a deploy file and an agent can all give, and an API
client from before it keeps getting the behaviour it was written against.
Checks are stored as JSON, so no migration rewrites them; recordings gained
a `script_style` column (migration `0034_script_style.sql`) whose default,
`test`, is what every earlier recording wrote.

A wrong choice fails loudly rather than quietly. A test file run as a
plain script stops at its first `test()` with "test() was called while a
test is running ... A plain script is one test already: name its parts
with test.step()". A plain script run as a test file defines no tests,
and the run's error says to set the style to `script`.

### New checks start as plain scripts

The check form, the recorder and the agent all start in the plain style. A
monitor is one journey, which a plain script says in the fewest lines
with nothing to learn first. A plain script is also what a recorder emits
and what someone pastes from another tool, and on the run page each call
is a step of its own rather than one row holding them all. The form's
"Plain script" and "Test file" switch changes the style; the starter
script follows the switch until someone edits it. An AI repair of a
failing check keeps the style the check is written in.

## How a plain script runs

ferridriver runs plain scripts itself: a file its config names under
`[test] scriptMatch` is bundled on its own and evaluated as the body of one
test, with the test's fixtures put on the global object for the length of
the run (see ferridriver's `site/docs/test-runner/scripts.md`). The runner
writes a plain script as `check.ts` under `scriptMatch`, a test file as
`check.test.ts` under `testMatch`, and everything after that is the same
pipeline: the listing, the stream reporter, the trace read into steps,
the video, the screenshot, the HAR archive, retries and every browser.

Wrapping the user's text in `test(..., async ({ page }) => { ... })`
inside ferricheck was the alternative, and it was turned down. Line
numbers in errors, in the trace's call sites and on the run page must be
the user's own, and a wrapper either shifts them or needs a source map
of its own; `import` lines would have to be found and hoisted, which is
parsing again. Bundling the file as its own module keeps its source map
exact for free, and evaluating it inside the test means every attempt and
repetition starts from a fresh top level.

## The check API

`check` is a global in both styles, typed for the editor by
`crates/ferricheck-core/src/check_api/check.d.ts`:

- `check.metric(name, value, { unit })` records a number on the run.
- `check.note(name, value)` records a short text on the run.
- `check.setHeaders(headers, { hosts })` sends headers with every later
  request to the named hosts and to no other host.
- `check.run` says which check, which attempt, and whether this is a try
  of an unsaved definition.

The run page shows what a script recorded under "Recorded by the script",
and the form's test results show it too. Metrics are also rolled up per
hour, check, location and name (`check_metrics_hourly`, written in the
run's own transaction like the latency rollup), and
`GET /api/v1/orgs/{org}/projects/{project}/checks/{id}/metrics?window=7d` answers each name's
mean, minimum and maximum over the window with a point per hour, or per
day past a week.

A check's `metricBudgets` (the form's "Metric budgets") bound what its
script records: `{ "name": "checkout", "max": 1500 }`, a `min`, or both.
A run whose tests passed fails when a value is outside its budget, or
when a budgeted name was not recorded at all, since a journey that stopped
measuring has changed; the run's error names the metric, the value and
the bound. A failed run alerts like any other, through the check's
failure threshold and its incident, so a slow checkout pages someone the
way a broken one does. Recording a name again replaces
its value; a run records at most 100 names of each kind, and each value is
bounded, so a script cannot grow a run's row without limit. Names, values
and units go through the job's secret redaction like everything else a run
reports: `check.note('user', process.env.APP_USER)` is stored as
`<secret>APP_USER</secret>`.

What the API leaves to what already exists:

- **Secrets and variables** stay `process.env.NAME`. Saving a check finds
  every literal `process.env.NAME` and refuses a name its project does not
  define, so a script never reads an undefined value at run time; a
  second accessor would need the same scan and would add nothing.
- **Named steps** are `test.step(name, body)`, Playwright's own, timed on
  the run page. A `check.step` would be a second name for it.
- **One-time codes** are `totp(process.env.MFA_SECRET)`, imported from
  `@ferridriver/test`.
- **Screenshots** are `expect(page).toHaveScreenshot()`, compared against
  the check's managed baselines.
- **Headers and credentials for every request** are the check's context
  options (`config.context.extraHeaders`, `httpCredentials`), with
  `{{NAME}}` placeholders. `check.setHeaders` exists for the one thing
  they cannot do: keep a token away from the third parties a page loads.

### How it is built

The API is a ferridriver extension the runner writes beside every script:
plain JavaScript (`check_api/runtime.js`) over ferridriver's public
surface. An automatic fixture holds the running test's context,
`test.info().annotate()` carries metrics and notes on the test's result,
and `context.route()` with `route.fallback()` adds headers for the named
hosts without taking a request away from the check's HAR replay or trace
propagation. The runner already follows ferridriver's stream reporter, so
the annotations arrive with each finished test and nothing new crosses
the process boundary.

Two other shapes were considered. A Rust extension of ferridriver would
need ferridriver in the runner's process, but the runner starts
ferridriver as a child (or in a sandbox container) so a crashed browser
takes down one run, and Rust has no stable plugin ABI to load one into the
child either. Hooks in ferridriver named for ferricheck would tie an
open-source engine to one product. The extension needs neither: its calls
run inside the script's own VM, with no IPC per call, and its bytecode is
compiled once per run like any extension's. Everything ferridriver gained
for this is general: plain scripts under `scriptMatch`, a `plain` codegen
target that emits the recorded steps alone, and the script globals' type
declarations.

## Compared with Catchpoint

Catchpoint runs Playwright code as a plain script too, and adds a
`Catchpoint` object of its own
([Playwright Scripting Guide](https://docs.catchpoint.com/docs/playwright-scripting-guide)).

| Catchpoint                                                                              | ferricheck                                                            | Notes                                                                                                                                                                                                   |
| --------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Plain top-level Playwright code                                                         | Plain script                                                          | Both run pasted code as is. ferricheck also runs test files, each test a result.                                                                                                                        |
| `Catchpoint.username()` / `password()`, by credential name                              | `process.env.NAME`                                                    | Checked at save: an unknown name is refused, a secret is redacted from everything a run reports.                                                                                                        |
| `Catchpoint.startStep(name)`                                                            | `test.step(name, body)`                                               | Catchpoint's steps are flat markers that also assign requests; ferricheck's are scoped blocks, nested if wanted, and every call is a step anyway. Requests are attributed to the step they happened in. |
| `Catchpoint.setIndicator(token, number)`                                                | `check.metric(name, number, { unit })`                                | Catchpoint's indicators are configured beforehand under Settings, Insight, by token; a metric needs no setup.                                                                                           |
| `Catchpoint.setTracepoint(token, text)`                                                 | `check.note(name, text)`                                              | The same difference.                                                                                                                                                                                    |
| `Catchpoint.storeGlobalVariable(value, name)`                                           | Not offered                                                           | State one check leaves for another couples them silently, and a run order nobody controls decides the result. A sign-in a check needs is a step of its own, or a project's storage state.               |
| `Catchpoint.uploadFile(input, file)`                                                    | Not offered                                                           | Project files today are storage states and HAR archives.                                                                                                                                                |
| Macros: `${random}`, `${time}`, `${locationname}`, `${randomlist(...)}`                 | JavaScript, and `check.run`                                           | `Math.random()`, `Date`, and the run's facts. `{{NAME}}` placeholders fill context options.                                                                                                             |
| `setHeader` (transaction scripts), credentials per child host                           | `check.setHeaders(headers, { hosts })`, `config.context.extraHeaders` | Scoped to hosts so a token stays with its API.                                                                                                                                                          |
| Not supported: `screenshot()`, `video()`, `routeFromHAR()`, `Browser`, `BrowserContext` | Supported                                                             | `context`, `browser`, `request`, `page.screenshot()`, `toHaveScreenshot`, a run's video, HAR replay and recording are all available.                                                                    |

## Editing

The check form's editor completes and checks a script against the
declarations the control plane serves (`GET /api/v1/editor/types`): the
`@ferridriver/test` package at the runners' revision, the check API, and
`globals`, which names the files each style sees. A plain script's
globals are ferridriver's `@ferridriver/test/script.d.ts` and the check
API; a test file's are the check API alone, since its fixtures arrive as
the test function's argument.
