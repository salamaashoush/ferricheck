# ferridriver capabilities, ferricheck usage, and gaps

Sources: ferridriver at `488fa743` (HEAD, the same rev ferricheck pins in
`Cargo.toml:50-52` and `.github/workflows/ci.yml:38`), ferricheck at `a19cd25`.
Paths prefixed `FD/` are under `../ferridriver`, `FC/`
under this repository.

Note: `FD/README.md` and `FD/CLAUDE.md` both undercount the workspace ("12
crates" / "11 crates"). The workspace also has `ferridriver-session`,
`ferridriver-trace`, `ferridriver-viewer`, `ferridriver-heap`,
`ferridriver-testjs`, `ferridriver-fixtures`, `ferridriver-gate`, and the
`packages/ferridriver-test` / `packages/ferridriver-extension` type packages.

---

## 1. Capability inventory

### 1.1 Crates and binaries

- `ferridriver`: the core. Browser, BrowserContext, Page, Frame, Locator,
  ElementHandle, routing, selectors, the backends. Also codegen, the device
  registry, audits, accessibility, heap, clock, credentials, Android and iOS.
- `ferridriver-cli`: the `ferridriver` binary. Subcommands: `init`, `mcp`,
  `test` (`t`), `bdd` (`b`), `rust-test` (`rt`), `run` (`r`), `install`,
  `codegen`, `session` (`s`), `config` (`cfg`), `doctor`, `ext`, `trace`,
  `merge-reports`, `upgrade`, `completions`
  (`FD/crates/ferridriver-cli/src/cli/mod.rs`). Global flags: `--format json`
  / `--json`, `-q`, `--color`, `-v/-vv`. Config flags `-c/--config` and
  `--no-inherit` (also `FERRIDRIVER_NO_INHERIT=1`).
- `ferridriver-config`: one schema for `ferridriver.{toml,yaml,json}`, keys in
  camelCase. Sections: `[test]`, `[mcp]`, `[browser]` instances,
  `[scripting]`, `[extensions]`, `[secrets]`. Layers stack machine, user,
  repo, cwd, then `--config`.
- `ferridriver-test`: the runner core (workers, fixtures, hooks, retries,
  reporters, snapshots, traces, UI mode, test-server protocol, component
  testing).
- `ferridriver-testjs`: the `.test.ts`/`.spec.ts` front end. It bundles with
  rolldown, compiles to QuickJS bytecode, collects `test`/`describe`, and
  runs through the core `TestRunner` (`FD/crates/ferridriver-testjs/src/lib.rs`).
- `ferridriver-script`: the QuickJS realm (on sibling repo `ferrijs`).
  Backs `run`, `run_script`, JS BDD steps, JS reporters and extensions.
- `ferridriver-expect`: auto-retrying matchers.
- `ferridriver-bdd` and `-macros`: Gherkin, 145 built-in steps, step bodies
  in Rust or JS/TS.
- `ferridriver-mcp`: the MCP server (rmcp, stdio and HTTP).
- `ferridriver-session`: named live sessions (see 1.10).
- `ferridriver-trace`: reads, redacts and rewrites trace zips (see 1.6).
- `ferridriver-viewer`: embedded Playwright web apps (see 1.9).
- `ferridriver-perf`: DevTools trace analysis (see 1.8).
- `ferridriver-heap`: V8 heap snapshot analysis, ported from the DevTools
  worker.
- `ferridriver-node`: `@ferridriver/node`, a NAPI core-only browser binding.
  It has no test runner.

### 1.2 Backends and platforms

`BackendKind` (`FD/crates/ferridriver/src/backend/mod.rs:436`):

- `cdp-pipe`: Chromium, the default.
- `cdp-ws` (alias `cdp-raw`): Chromium over WebSocket. It can attach to a
  running Chrome.
- `webkit`: Playwright's WebKit via `pw_run.sh`.
- `bidi`: Firefox.
- `webdriver`: Safari, and Appium-style targets.

`BrowserKind` is chromium, firefox, webkit or safari. There is Android
emulator and device automation (`FD/crates/ferridriver/src/android.rs`,
`android/`; `AndroidDevice`, `AndroidWebView`, managed emulators with
`pkg`/`apkPath`). iOS simulators are in `ios.rs` and `install/ios.rs`.
`ferridriver install` covers chromium, chromium-headless-shell, firefox,
webkit and axe, with `--with-deps` on Linux.

### 1.3 Test runner (`ferridriver test`)

Flags are in `FD/crates/ferridriver-cli/src/cli/test.rs` and `runner.rs`:

- **Selection:** `-g/-G` grep, `--tag`, `--last-failed`, `--only-changed`,
  `--list`, `--project` (repeatable).
- **Run control:** `--retries`, `--timeout`, `--max-failures`,
  `--repeat-each`, `--shuffle[=seed]`, `--forbid-only`, `-j/--workers`
  (count or `%`), `--shard X/N`, `--fail-fast`.
- **Snapshots:** `-u/--update-snapshots`, `--ignore-snapshots`.
- **Modes:** `--watch` (TUI), `--ui` (Playwright UI-mode app),
  `--debug[=start|fail]` (parks the worker and publishes a live session),
  `--module-alias`.
- **Browser flags** (`cli/browser.rs`): `--browser`, `--backend`,
  `--headless/--headed`, `--executable-path`, `--connect`, `--auto-connect`,
  `--user-data-dir`.

Reporters (`FD/crates/ferridriver-test/src/reporter/mod.rs:569-720`):

- Terminal: `list`, `line`, `dot`, `progress`, `github`, `tap`, `tap-flat`,
  `teamcity`, `usage`, `null`.
- Files: `json` (Playwright JSON shape, with nested `steps`, `stdout` and
  `attachments`), `junit`, `html`, `blob` (zip with `events.jsonl`),
  `markdown`, `ctrf`, `perfetto`, `allure`, `rerun`, `cucumber-json`,
  `cucumber-html`, `messages`/`ndjson` (Cucumber messages).
- Custom JS/TS reporters use Playwright's reporter API v1/v2, including
  `onStepBegin`, `onStepEnd` and `onStdOut`
  (`FD/crates/ferridriver-script/src/reporter.rs`).
- Internally the runner emits `ReporterEvent::{RunStarted, WorkerStarted,
  TestStarted, StepStarted, StepFinished, ...}` (`reporter/mod.rs:120-148`).

Config (`FD/crates/ferridriver-config/src/test.rs`):

- **Trace modes** (`TraceMode`, :28): off, on, retain-on-failure,
  on-first-retry, on-all-retries, retain-on-first-failure,
  retain-on-failure-and-retries. A trace option may also carry
  `{ mode, screenshots, snapshots, sources, attachments }`.
- **Video** (`VideoMode`/`VideoConfig`, :103/:172): needs `ffmpeg`.
- **Screenshots** (`ScreenshotMode`, :191): with `fullPage` and
  `omitBackground`.
- **Projects** (`ProjectConfig`, :1228): name, testMatch, browser, `use`,
  retries, timeout, repeatEach, `dependencies`, `teardown`, `default`,
  workers, tag, expect, metadata.
- **Other keys:** `webServer` (list, reuseExistingServer, env), `globalSetup`
  and `globalTeardown`, `retryStrategy`, `failOnFlakyTests`,
  `reportSlowTests`, `captureGitInfo`, `contextPrewarm`, `profiles`.
- **`use` block** (`ContextConfig`, :782): `device` (expands a registry
  entry, :~740), isMobile, hasTouch, viewport, screen, browserName, baseURL,
  actionTimeout, navigationTimeout, trace, video, screenshot, colorScheme,
  locale, deviceScaleFactor, offline, javaScriptEnabled, bypassCSP,
  acceptDownloads, userAgent, timezoneId, geolocation, permissions,
  extraHTTPHeaders, httpCredentials, ignoreHTTPSErrors, proxy,
  serviceWorkers, storageState, reducedMotion, forcedColors,
  testIdAttribute, plus open option-fixture keys.
- **`[secrets]`:** `env = [...]` and/or `file = ".env.secrets"`. These are
  redacted from traces, reports and error context
  (`FD/crates/ferridriver-config/src/lib.rs:106-180`, commit `4a59d719`).
- **`[scripting]`:** `allowEnv`, and `permissions` with read, write, net and
  sys.
- **`ferridriver.config.ts`:** `defineConfig` covers the `[test]` section
  only (`FD/packages/ferridriver-test/index.d.ts:313-395`).

### 1.4 JS/TS test file format

```ts
import { test, expect, devices } from '@ferridriver/test';
test.use({ ...devices['iPhone 15'] });
test('journey', async ({ page, context, request, browser, browserName, baseURL }, testInfo) => {
  await test.step('sign in', async () => { /* ... */ });
});
```

- `@playwright/test` and `playwright/test` are native aliases of
  `@ferridriver/test` (`FD/crates/ferridriver-script/src/bindings/native_modules.rs:44,275`).
  Unmodified Playwright specs therefore run, and `--module-alias` or
  `[test].moduleAliases` adds more.
- Other modules a script can import: `ferridriver`, `fs`, `node:*`
  builtins, and relative TS imports, which are bundled.
- Fixtures (`index.d.ts:130`): page, context, request, browser, browserName,
  headless, isMobile, hasTouch, baseURL, testInfo. `test.extend`,
  worker-scoped fixtures, option fixtures and `mergeTests` are supported.
- Test API: `test.step` (with box, subtitle and params), `test.step.skip`,
  `describe` modes, annotations (skip, slow, fixme, fail, only, tag, info),
  `test.use`.
- Types live in the 3,085-line `FD/packages/ferridriver-test/index.d.ts`
  plus `node.d.ts` and `bdd.d.ts`.

### 1.5 Core API surface (Playwright parity plus extras)

- **Page, Locator, Frame, FrameLocator, ElementHandle, JSHandle:** full
  Playwright shape, including getBy*, `ariaSnapshot` and
  `ariaSnapshotJSON`, `pause`.
- **Network:** `page.route` / `context.route` / `unroute` / `unrouteAll`,
  `routeWebSocket`, `routeFromHAR` (with `update`), `recordHar` context
  option, and `tracing.startHar` / `stopHar` (`FD/crates/ferridriver/src/tracing.rs`,
  `har.rs`, `route.rs`, `web_socket_route.rs`).
- **Request API:** `request.newContext`, `APIRequestContext`, and
  `storageState` (commit `ed40213c`; `index.d.ts:2738-2760`).
- **Emulation:** device registry of 207 Playwright descriptors
  (`FD/crates/ferridriver/src/devices/deviceDescriptorsSource.json`,
  `devices::all()/get()`). Also viewport, locale, timezoneId, geolocation
  plus `setGeolocation`, `setOffline` / `offline`, `emulateMedia` (media,
  colorScheme, reducedMotion, forcedColors, contrast), userAgent,
  extraHTTPHeaders, httpCredentials, proxy.
- **Permissions:** mapped per engine (`FD/crates/ferridriver/src/permissions.rs`).
- **Clock:** `page.clock` / `context.clock` (`clock.rs`).
- **Passkeys:** a virtual WebAuthn authenticator via `context.credentials`
  (`credentials.rs`).
- **Storage state:** cookies, localStorage, IndexedDB, OPFS and credentials
  (`index.d.ts:2476`).
- **Chromium-only extras:** `startTracing` / `stopTracing` (DevTools trace
  events), `metrics()`, `page.coverage`, JS coverage, CPU profile,
  `takeHeapSnapshot()` (queryable handle), `newCDPSession`.
- **Audits:**
  - `page.checkAccessibility()` runs axe-core; it needs
    `ferridriver install axe` (`accessibility.rs`).
  - `page.checkPageQuality()` runs ten Lighthouse SEO and best-practices
    audits (`audits.rs`, `index.d.ts:1126-1170`).
- **WebMCP:** page-registered agent tools (`web_mcp.rs`).
- **Screencast:** `page.startScreencast(quality, maxW, maxH, cb)` /
  `stopScreencast`, ferridriver-specific. It shares one stream with trace and
  video (`FD/crates/ferridriver/src/backend/screencast.rs`; QuickJS
  `bindings/page/mod.rs:3482`; NAPI `ferridriver-node/src/page.rs:2217`).
  It is missing from `index.d.ts`.
- **Missing:** network or CPU throttling. Nothing in core calls
  `Network.emulateNetworkConditions` or `Emulation.setCPUThrottlingRate`.
  Throttling exists only as Lantern simulation constants in
  `ferridriver-perf/src/lantern/constants.rs`. Scripts can reach it on
  Chromium through `newCDPSession`.

### 1.6 Tracing and trace format

- Format: Playwright trace format v8 (`FD/crates/ferridriver/src/trace.rs:1-34`).
  `npx playwright show-trace` and trace.playwright.dev open it. The zip
  contains:
  - `trace.trace`: JSONL. The first line is `context-options` with
    `version: 8`. Actions are `before`/`input`/`after` plus `log` lines, and
    `frame-snapshot` DOM snapshots surround actions.
  - `trace.network`: JSONL of `resource-snapshot` HAR entries, with
    `_monotonicTime`, `_failureText` and `_frameref`.
  - `resources/`: screencast JPEGs (`<pageId>-<epochMs>.jpeg`) and bodies
    stored by sha1.
- `before` events are written as each action starts, so a live trace shows
  in-flight actions. Network entries, however, are built and pushed only
  when tracing stops (`tracing.rs:~395-430`).
- `ferridriver-trace`: `TraceSource::open`, `TraceModel::load`,
  `all_actions`, `failures`, and the model types `Action`, `NetworkEntry`
  (timings, failure, headers, body ref), `ScreencastFrame`, `ContextEntry`.
  It also has `redact::{Redactor, rewrite_zip, RewriteOptions}` and the
  `locator_generator::as_locator` family (`FD/crates/ferridriver-trace/src/`).
- HAR gaps still open: no `_transferSize`, no redirect linking, and
  `NetworkTimings` are all `None` on Firefox and WebKit (`model.rs:265`).
- CLI: `ferridriver trace ls | view | show --errors`.

### 1.7 Video and screenshots

- Video uses ffmpeg (`ffmpeg.rs`, `video.rs`). Config is
  `[test.video] mode/width/height`, or `recordVideo` on the context. It
  shares the screencast with the trace (commit `d1b6064d`).
- Screenshots: page, element, full page, `toHaveScreenshot` snapshots, and
  `screenshot` config modes. `error-context.md`, the aria snapshot of the
  failing page, is attached on failure.

### 1.8 Performance (`ferridriver-perf`)

- Input: the events from `page.stopTracing()`. Entry points are
  `analyze_values(&[Value])` and `analyze_json(&[u8])`
  (`FD/crates/ferridriver-perf/src/lib.rs`).
- `Report { url, duration_ms, metrics, insights, requests }`:
  - `Metrics`: FP, FCP, LCP, DCL, load, CLS, INP (longest interaction),
    total requests, transfer bytes.
  - `requests`: `RequestSummary` with start_ms and phases (commit
    `488fa743`), render_blocking, server_response_ms.
- 19 DevTools insights: LCP breakdown and discovery, CLS culprits,
  render-blocking, document latency, third parties, image delivery, font
  display, cache, legacy JS, duplicated JS, forced reflow, DOM size, INP
  breakdown, and others.
- Lantern simulator, with presets for slow 4G, regular 3G and dense 4G
  (`lantern/constants.rs`).
- Chromium only, because the tracing API is CDP.
- Exposed through the MCP `diagnostics` `trace_start`/`trace_stop`
  (`FD/crates/ferridriver-mcp/src/tools/network.rs:95-135`). It is not wired
  into the test runner as a config option.

### 1.9 Viewer (`ferridriver-viewer`)

- Embedded Playwright apps: `App::TraceViewer` (trace viewer plus
  `uiMode.html`) and `App::Recorder` (the recorder/inspector UI), vendored
  as zips (`FD/crates/ferridriver-viewer/src/apps.rs:20-45`, `assets/`).
- Embeddable. The `server` feature, on by default, provides `router(app,
  FileRoots)` plus `/trace/file?path=`. With `default-features = false`
  you get just assets, `content_type` and `cache_control`. ferricheck uses
  this mode.
- Live trace: when a trace's JSON is missing, `files.rs` synthesizes a
  descriptor of the files written so far, so the viewer polls a growing
  recording (`files.rs:11,154-171`).
- Nothing in the workspace serves `App::Recorder`. Only its unpacking is
  tested (`apps.rs:165`).

### 1.10 Live sessions, debugging, remote control

- `ferridriver-session` is Playwright's `Browser.bind` equivalent
  (`FD/crates/ferridriver-session/src/lib.rs`):
  - A registry descriptor in the user cache dir.
  - A NUL-delimited JSON wire over a Unix socket or TCP (`Endpoint::Tcp`,
    `server.rs:25-34`), with a 64 MiB frame cap.
  - One verb, `run` (a script). Streamed events: `Console`, `Action`
    (start/log/end with params, duration, error, location), `Code` (the
    generated source line) and `Page` (`protocol.rs:155-195`).
  - JS: `browser.bind(title, { host, port })`.
- CLI:
  - `session open|list|close|attach`.
  - `ferridriver run --session <id> [--context]`.
  - `run --trace`: human-readable action log on stderr.
  - `run --code ts|rust|gherkin` and `--code-out`: codegen by doing.
  - `run --report`.
  - `run --json`: one document `{status, value, error}`.
- `test --debug`: steps through API calls (`testDebug.stepOver/pauseAt/resume`),
  or `--debug=fail` holds at the failure. The live browser is published as a
  session (`FD/crates/ferridriver-test/src/debug.rs`).
- `test --ui`: Playwright's UI-mode app over Playwright's test-server
  JSON-RPC websocket (`test_server/mod.rs`). The VS Code extension can drive
  it too.
- There is no screencast-over-session and no input-relay verb. Remote
  "watch and drive" therefore has to be assembled from `startScreencast`
  plus scripts.

### 1.11 Codegen and recorder

- `ferridriver codegen [url] [-o file] [--language ts|rust|gherkin]
  [--pick-locator]` (`FD/crates/ferridriver-cli/src/commands/codegen.rs`).
- Limits (`FD/crates/ferridriver/src/codegen/recorder.rs`):
  - It always launches its own headed Chromium. `viewport` is never set
    from the CLI.
  - It injects `recorder.js` and reports actions through `exposeFunction`.
- Actions recorded: navigate, click, dblclick, fill, press, select, check,
  uncheck (`codegen/mod.rs:19`). No assertions.
- The TS emitter writes a `ferridriver run` script, not an
  `@ferridriver/test` test file. Its preamble is
  `if (typeof page === 'undefined') { chromium().launch() ... }`
  (`codegen/emitter.rs:92-150`).
- `codegen/echo.rs` renders any executed action as code. It backs
  `run --code`, secret-aware.

### 1.12 MCP server (`ferridriver mcp`)

- Tools: `connect`, `navigate`, `page`, `snapshot`, `screenshot`,
  `evaluate`, `search_page`, `diagnostics` (console, network, trace_start,
  trace_stop with a perf report), `run_script`, `run_bdd`,
  `ferridriver_extensions`, `webmcp_tools`, `webmcp_call`
  (`FD/crates/ferridriver-mcp/src/tools/*.rs`).
- Transports: stdio, or `--transport http --port`.
- `run_script` globals: page, context, request, browser, args, vars,
  console, fs, artifacts, fetch.

### 1.13 Extensions and types

- Extensions use `@ferridriver/extension` `defineTool`. Packages can claim
  import specifiers (`provides.modules`/`aliases`) and expose `tools.*` to
  scripts. Sidecars are long-lived child processes over fd3/fd4
  (`ferridriver-script/src/sidecar.rs`).
- `ferridriver ext types [-o dir]` writes `@ferridriver/test/index.d.ts`,
  `node.d.ts`, `@ferridriver/extension/index.d.ts` and `package.json`.
  These are `include_str!` copies embedded in the CLI crate
  (`FD/crates/ferridriver-cli/src/commands/ext/types.rs`), so they match the
  binary exactly. `ferridriver init` also writes them.
- `ext check`, `ext dev`: typecheck and load extensions.

### 1.14 BDD and Node

- BDD: `ferridriver bdd [--steps glob] [--tags] [--dry-run] [--ui]`, with
  Cucumber reporters and 145 built-in steps.
- Node: `@ferridriver/node` exposes the browser API only. It is not needed
  by ferricheck.

---

## 2. How ferricheck uses ferridriver today

### Browser checks: `FC/crates/ferricheck-runner/src/exec/browser.rs`

- **Config.** `config_toml` (:45-90) writes `ferridriver.toml`:
  - `[test]`: `testMatch=["check.test.ts"]`, `outputDir="out"`,
    `trace="on"`, `screenshot="off"`, timeout, `workers=1`, `retries=0`.
  - `[test.browser]`: `headless=true`, `browser=<chromium|firefox|webkit>`.
  - Optional `[test.video]`: on, 1280x720.
  - `[scripting]`: `allowEnv=[secret names]`; permissions read `.`, write
    `./out`, `net=true`, `sys=false`.
  - `[secrets] env=[secret names]`.
- **Process.** `command()` (:92-120) spawns `ferridriver` with `env_clear()`.
  It passes through only PATH, HOME, TMPDIR, LANG, XDG_CACHE_HOME,
  PLAYWRIGHT_BROWSERS_PATH and DISPLAY, plus `NO_COLOR=1`,
  `FERRIDRIVER_NO_INHERIT=1` and the secrets. Args are
  `test --no-inherit -c ferridriver.toml --reporter json --headless`.
- **Report parsing.** It reads `out/results.json` (Playwright JSON report:
  suites, specs, tests, results with error, attachments, startTime and
  stdout). Attachments used: `trace`, `video`, and `error-context` (the aria
  snapshot of the failing page).
- **Traces.** `TraceModel::load` reads each trace.
  `evidence.rs` (`FC/crates/ferricheck-runner/src/exec/evidence.rs`) turns
  it into steps, frames (screencast), network, console, page errors, counts
  and a verdict. `rewrite_zip` with `drop_media_bodies` and
  `drop_image_attachments` re-redacts before upload. Video is uploaded per
  capture policy.
- **Explore.** `explore()` (:615-680) runs
  `ferridriver run --no-inherit --json explore.js -- <url>`. The script
  launches the browser, does `goto`, then
  `page.locator('body').ariaSnapshot()`. Title, URL and snapshot feed the
  AI author.

### Performance checks: `FC/crates/ferricheck-runner/src/exec/perf.rs`

- Runs `ferridriver run --no-inherit --json perf.js -- <url> <device> <timeout>`.
- The script launches its own Chromium. "Mobile" is a hand-written
  Lighthouse "moto g power" context (412x823, DPR 1.75, UA), not the device
  registry. It calls `page.startTracing()`, then `goto` and networkidle with
  5 s, then `stopTracing()`.
- All trace events come back inside the stdout JSON document, capped at
  512 MiB (`MAX_TRACE`). `ferridriver_perf::analyze_values` runs in the
  runner process and produces Web Vitals, insights and a waterfall. Budgets
  are evaluated in ferricheck.

### Server

- `FC/crates/ferricheck-server/src/api/trace_viewer.rs`: serves
  `ferridriver_viewer::App::TraceViewer` assets at `/trace/`, with the
  `server` feature off. The run page embeds it.
- `FC/crates/ferricheck-server/src/ai.rs:67`: `SCRIPT_GUIDE` tells the model
  to write an `@ferridriver/test` file using role and label locators and
  `process.env` secrets. Drafts (`api/drafts.rs`) run explore, then
  write, then try, then rewrite.

### Core model

`FC/crates/ferricheck-core/src/check.rs:79-86`: `BrowserConfig { script,
browser, capture }`. It has no device, locale, timezone, geolocation,
viewport, storage or retries. `PerformanceConfig.device` is desktop or
mobile only.

### Web

- `web/src/components/app/check-form.tsx:454`: the script editor is a
  plain `<Textarea>`, with no autocomplete.
- `web/package.json:14`: `ferridriver ext types -o e2e/.types && tsc
  --noEmit -p e2e`. The types already flow into the repo at build time, but
  only for the e2e suite.
- `web/e2e/*.test.ts` plus `web/e2e/ferridriver.toml` run the app's own
  end-to-end tests: two `webServer`s, `trace="retain-on-failure"`.

---

## 3. Gaps

### 3a. Features ferridriver has that ferricheck should use

Roughly ordered by user value per effort.

1. **Emulation per browser check.** Add optional fields to `BrowserConfig`:
   - `device` (registry name),
   - `locale`, `timezoneId`, `geolocation` (+ `permissions`),
   - `colorScheme`, `viewport`,
   - `extraHTTPHeaders`, `httpCredentials`, `proxy`, `ignoreHTTPSErrors`,
     `offline`.

   Emit them under `[test.browser.use]` in `config_toml`, where
   `device = "Pixel 7"` expands itself. This is zero ferridriver work.
   Geolocation monitoring ("does the EU cookie wall render from this
   location") and mobile journeys come for free.
2. **Multi-browser in one run.** Use `[[test.projects]]` (one per browser or
   device) instead of one ferridriver invocation per browser. It runs in
   one process, and the JSON report carries the project name per test.
3. **Playwright compatibility as a product feature.** `@playwright/test`
   imports work natively. Say so in `check-form.tsx` and in the AI guide, so
   users can paste existing Playwright specs. Optionally import a
   `playwright.config.ts` `use` block.
4. **Editor autocomplete.** Replace the Textarea with Monaco or CodeMirror
   plus a TS worker, fed by `ferridriver ext types`. The web build already
   runs that command (`web/package.json:14`). Point it at
   `web/public/types/` or bundle the `.d.ts` as a string and call
   `addExtraLib('file:///node_modules/@ferridriver/test/index.d.ts', ...)`.
   The types match the pinned binary exactly.
5. **Web Vitals inside user journeys.** Browser checks could call
   `page.startTracing()` / `stopTracing()` around the journey. The runner
   could inject this through a wrapper fixture, an extension, or a
   ferridriver option (see 3b.2) and then run `ferridriver-perf` over the
   events. Today vitals exist only for single-URL perf checks.
6. **Device registry in perf checks.** The registry has 207 devices, so
   `device` can be any of them (`Moto G4`, `Pixel 7`, `iPhone 15`). Keep the
   Lighthouse "moto g power" default for Lighthouse parity.
7. **Login reuse.** Two options:
   - `projects` with `dependencies` (a setup project writes
     `storageState`), or
   - cache `context.storageState({ path })` between runs as an encrypted
     per-check artifact, fed back through `use.storageState`.

   This cuts load on customers' login endpoints and keeps MFA off the
   per-minute path. Passkey logins can use `context.credentials`, the
   virtual WebAuthn authenticator.
8. **Accessibility and SEO checks.** `page.checkAccessibility()` (axe; the
   runner image needs `ferridriver install axe`) and
   `page.checkPageQuality()` (Lighthouse SEO and best-practices audits)
   give new check kinds, or opt-in assertions, at little cost.
9. **Third-party blocking and mocking.** Use `context.route` to block
   analytics or ads during checks (a per-check blocklist). Use
   `routeFromHAR` for deterministic dependencies, and `page.clock` for
   time-dependent pages.
10. **Retries and flake classification.** ferricheck sets `retries = 0`.
    With ferridriver retries plus `trace = "on-first-retry"`, the JSON
    report marks `flaky` directly. That feeds `FailureCategory::Flaky` in
    `ai.rs` with evidence instead of a guess.
11. **AI authoring loop.** Explore today is one aria snapshot. Better:
    - open a session on a runner (`browser.bind` over TCP, or
      `ferridriver session open`) and let the model iterate with
      `run --session --json`, getting `Action`/`Console` events back;
    - generate the final test from what actually ran with
      `run --code ts`;
    - `codegen --pick-locator` answers "what do I call this element".

    Alternatively, point the model at `ferridriver mcp --transport http` on
    the runner.
12. **Live run view.** The viewer already reads a growing trace directory
    (`files.rs` synthesized descriptor). A "watch this run" mode could
    proxy the in-progress trace dir from the runner. Caveat: network
    entries appear only at stop.
13. **Heap and coverage** (later): memory-leak checks through
    `takeHeapSnapshot()` and `ferridriver-heap`, and unused JS/CSS reports
    through `page.coverage`.
14. **Real-device monitoring** (later): Safari via `webdriver`, Android
    Chrome and WebView, and iOS simulators already exist in ferridriver.

### 3b. What ferridriver lacks, and should add for a monitoring platform

1. **Machine-readable live event stream for `test`.** Add a built-in
   `--reporter jsonl` (stdout, or a path or fd). It would serialize the
   existing `ReporterEvent` stream (TestStarted, StepStarted, StepFinished
   with pw:api actions, stdout, TestFinished) as they happen. The blob
   reporter already serializes these same events to `events.jsonl`, but
   only at the end. Also add a JSON form of `run --trace`, which today is
   human text on stderr (`commands/run/console.rs`). This enables live step
   progress and earliest-failure alerting. ferricheck could write a JS
   reporter instead, but it would run inside the sandboxed realm.
2. **Perf capture in the test runner.** Add `use.perf: 'off' | 'on' |
   'retain-on-failure'` (Chromium; a no-op or warning elsewhere). It would
   start a DevTools trace per test, attach `perf-trace.json` and a
   `ferridriver-perf` report (vitals per navigation and per `test.step`)
   as attachments, and expose them in the JSON report. Separately,
   `ferridriver run` should be able to write large results or attachments
   to files instead of returning them inline. ferricheck currently pipes up
   to 512 MiB of trace JSON through stdout.
3. **Network and CPU throttling as first-class API.** Add
   `context.setNetworkConditions({ offline, latency, download, upload })`
   or a `use.networkConditions` preset (`slow-4g`, `3g`), plus
   `cpuThrottling`. Map them to CDP `Network.emulateNetworkConditions` and
   `Emulation.setCPUThrottlingRate`, and to BiDi or WebKit where available,
   rejecting by name elsewhere. Today only Lantern simulates this
   (`ferridriver-perf/src/lantern/constants.rs`).
4. **A recorder usable from a web app.**
   - `Recorder::attach(page, sink)` should work on any page, including a
     headless one on a remote runner, and stream `Action`s to a channel.
     Today it always launches its own headed Chromium
     (`codegen/recorder.rs:113`).
   - An emitter mode that writes `@ferridriver/test` files
     (`test('...', async ({ page }) => {...})`). Today it writes a
     `ferridriver run` script with a `chromium().launch()` preamble.
   - Assertion recording (visible, text, URL), as Playwright's toolbar
     offers.
   - Either serve the vendored `App::Recorder` UI, or define a
     screencast-plus-input relay.
5. **Remote "watch and drive" over sessions.** Add a session event carrying
   screencast frames (the `ScreencastHub` already fans out), and an `input`
   verb for mouse, keyboard and wheel that dispatches directly rather than
   compiling a script per event. Together with item 4 this gives
   interactive authoring in the browser against a runner-hosted headless
   browser. Also add auth on the TCP endpoint, because it executes arbitrary
   scripts.
6. **Types as a consumable artifact.** Today the `.d.ts` files are
   `include_str!` in `ferridriver-cli` only. Options:
   - `ferridriver ext types --stdout` or `--bundle`: one file, ready for
     Monaco `addExtraLib`;
   - a tiny crate or published npm package exporting them.

   Also add `startScreencast` / `stopScreencast` to `index.d.ts`; the
   binding exists but the declaration does not.
7. **HAR and trace completeness.** These follow ferricheck's own earlier
   upstream list (`FC/docs/design/run-detail-research.md:209-230`); items 1,
   2 and 4 landed, item 3 is open:
   - `_transferSize`,
   - redirect entries linked by `redirectURL`,
   - Firefox and WebKit phase timings,
   - network entries streamed into `trace.network` during recording, so
     live traces show requests.
8. **Browser-level egress policy.** Add `use.blockPrivateNetworks` or
   `[browser] denyHosts`, enforced in the browser through a route-level
   deny plus a resolved-IP check, or `--host-resolver-rules` on Chromium.
   Today only the script realm has a `net` permission. ferricheck relies on
   network isolation of public runners for SSRF safety
   (`browser.rs:1-6`).
9. **Lightweight device registry.** Move `devices` (the JSON plus
   `get`/`all`) into a dependency-free crate, as was done with
   `ferridriver-trace`. ferricheck's server can then list and validate
   device names without the whole automation crate.
10. **Monitoring helpers.** These could be core or a first-party extension
    via `@ferridriver/extension`:
    - TOTP generation for MFA logins (none exists today),
    - a typed custom-metric API (`testInfo.metric(name, value)` reported in
      JSON) for business timings,
    - certificate assertions on the main response. Note:
      `response.securityDetails()` and `serverAddr()` already exist
      (`index.d.ts:1874-1875`), so ferricheck can read the issuer and
      `validTo` today. Only a matcher such as `toHaveValidCertificate` is
      missing.
11. **Test-file codegen for AI drafts.** Add `run --code ts --as-test`: wrap
    echoed actions as an `@ferridriver/test` spec, not a script. AI-explored
    sessions could then emit a ready check directly.
