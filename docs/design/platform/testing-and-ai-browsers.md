# Browser testing, automation and AI-browser platforms: what ferricheck should take

Collected 2026-10-21 from vendor docs where reachable (WebSearch/WebFetch). Marked "vendor claim" where a number or behaviour comes from marketing copy only, "3rd party" where it comes from a review. octomind.dev did not resolve from this machine, so Octomind is from its marketing pages and reviews. mabl's help center returned 403 to direct fetches, so mabl is from search excerpts of its own help pages.

Prior research in this repo already covers the run page (`docs/design/run-detail-research.md`, `docs/design/run-detail.md`), so section 4 here only adds what that does not.

## 0. What ferricheck and ferridriver already have (local, checked)

- The browser check script field is a plain shadcn `Textarea` (`web/src/components/app/check-form.tsx:454`). No editor, no highlighting library in `web/package.json`.
- ferridriver generates the editor surface for its test API: `ferridriver ext types -o e2e/.types` writes `@ferridriver/test/index.d.ts` (124 KB, 3085 lines, deliberately no index-signature escapes) plus `@ferridriver/extension/index.d.ts` (20 KB). That is exactly the input an editor's TS service needs.
- ferridriver embeds Playwright's own front-ends (`crates/ferridriver-viewer/src/apps.rs`): the trace viewer + UI mode build, and the recorder/inspector ("resume, step, pick locator, call log"), pinned to a Playwright version. It has a `codegen` CLI command (`crates/ferridriver-cli/src/commands/codegen.rs`) and `Page::start_screencast(quality, max_width, max_height)` returning a frame channel on every backend (`crates/ferridriver/src/page.rs:4721`).
- So ferricheck does not need to build a recorder, trace viewer or live-view transport from scratch. It needs to host them.

## 1. Test authoring

### Recorders: extension vs hosted browser

- **Extension recorders** (Ghost Inspector "Web test recorder", BrowserStack's older recorder, Datadog). Cheap to build, run in the user's own browser. Reflect's team argues against this: recordings get skewed by existing logins, cookies, proxies, or starting mid-flow (3rd party, abstracta review). https://abstracta.us/blog/tools/reflect-review-the-new-automated-web-testing-tool/
- **Hosted cloud browser recorders** (Reflect, KaneAI "Manual Interaction", Browserbase live view used for login). Reflect records in "an instrumented browser session in our cloud that is shared with you on screen inside the web app", pristine state per test, device profiles for desktop/mobile/tablet, and records drag-and-drop, file upload, iframes, Shadow DOM. https://reflect.run/no-code-test-automation/ , https://reflect.run/docs/overview/quick-start
- **KaneAI** mixes the two: natural-language authoring in a live cloud session, plus "Manual Interaction" to drive the app yourself and have steps recorded; a `/` slash menu inserts API calls, variables, secrets. https://www.testmuai.com/kane-ai/test-authoring/
- **Desktop app recorders**: mabl Trainer, BrowserStack Low Code desktop app.
- **Playwright codegen**: local headed browser + Inspector; records click/fill, toolbar assertions `assert visibility`, `assert text`, `assert value`; locators prioritise role, text, test id and refine until unique; emulation flags `--device`, `--viewport-size`, `--color-scheme`, `--timezone`, `--geolocation`, `--lang`; `--save-storage` / `--load-storage` for auth state; `page.pause()` opens codegen controls inside a custom setup. VS Code: "Record new", "Record at cursor". https://playwright.dev/docs/codegen

For ferricheck: the hosted-browser model fits a SaaS monitor (the runner already has the browser; secrets stay server-side; clean state matches what the scheduled run sees). The extension model is the wrong fit because the recorded environment differs from the monitored one.

### Locator picking

- Playwright: "Pick locator" in Inspector, UI mode (hover the DOM snapshot, edit in a playground, copy), VS Code. 1.59 adds `page.pickLocator()` as an API. https://playwright.dev/docs/test-ui-mode , https://playwright.dev/docs/release-notes
- Ghost Inspector: CSS/XPath target plus ordered **backup selectors** (`+`/`-` beside the target), tried in order. https://docs.ghostinspector.com/test-editor/
- BrowserStack LCA: records "key attributes" of each element; runtime tries them in a priority order you can tune per project (mark attributes reliable/unreliable). https://www.browserstack.com/docs/low-code-automation/test-recording/browserstack-ai/ai-self-heal

### Step-based no-code editors and code export

- **Ghost Inspector** operations: Click (left/right/double), Assign, Keypress, Mouse over, Drag and drop; Pause, Execute JavaScript, Capture Screenshot, Exit Test (pass/fail); Go to URL, Go back, Refresh; assertions: element present/not, visible/not, text equals/not, contains/not, "JavaScript returns true"; Set Variable, Extract from element, Extract from JavaScript; **Import steps from test** (modules). Step flags: optional, conditional, notes shown in results. Element timeout default 15 s. Target `url` asserts the current URL. `window:` prefix targets another tab. Export: Selenium only. https://docs.ghostinspector.com/test-editor/
- **BrowserStack Low Code Automation**: plain-English steps, modules, datasets, variables, secrets (masked), API steps, temporary/permanent email inboxes per test, TOTP 2FA (July 2026 desktop release). Export is `.side` (Selenium IDE) or Nightwatch.js via REST API, then Selenium IDE's exporters to other languages; no Playwright export found. Pro plan only. https://www.browserstack.com/docs/low-code-automation/advanced-use-cases/export-tests , https://www.browserstack.com/docs/low-code-automation/test-recording/test-email-workflows
- **KaneAI**: claims export to Selenium, Playwright, Cypress, Appium (vendor claim); older docs say Selenium Python is the default and Playwright was restricted; Kane CLI exports Playwright and can re-read its own export (vendor). A 3rd party review says exports don't run elsewhere "without modification". Treat export fidelity as unproven. https://www.testmuai.com/blog/playwright-cli-vs-kane-cli/ , https://bug0.com/knowledge-base/kane-ai
- **Reflect**: "Segments & Composition" (reusable segments), "Variables & Parameters", "Email / SMS Testing", "Testing Visual State", "API Testing", "Test with AI". No code export documented. https://support.smartbear.com/reflect/docs/
- **Octomind, QA Wolf**: the opposite bet. Output *is* plain Playwright code the customer owns; AI writes and repairs it, execution stays deterministic. https://www.octomind.dev/product/playwright-e2e-tests , https://www.qawolf.com/education/playwright-ui-testing

Lesson: step editors that export to code lose fidelity (variables, modules, OTP steps don't map). ferricheck's source of truth is already a ferridriver test file, which is the Octomind/QA Wolf position. A step view, if ever wanted, should be a *read-only projection* of the code's `test.step`/actions (as the trace already gives), not a second authoring model.

### AI test generation

- **From natural language**: Cypress `cy.prompt()` (GA on all plans) with two workflows: "generate and export" (eject code, commit) and "continuous self-healing" (keep the prompt; generated code is cached and only regenerated when the cached selector fails or the DOM changes enough). Needs a Cypress Cloud connection at runtime. https://docs.cypress.io/api/commands/prompt , https://docs.cypress.io/cloud/features/cypress-ai-features
- **Playwright Test Agents** (1.56+): `npx playwright init-agents --loop=<client>` installs three agent definitions: **planner** (explores the app, writes a Markdown plan), **generator** (plan to test files), **healer** (runs the suite, repairs failures). Needs a seed test. Supports VS Code, Claude Code, Codex, OpenCode loops. https://playwright.dev/docs/release-notes
- **From a URL crawl**: QA Wolf "mapping" crawls the app, ranks flows by user impact and change frequency, flags untested paths (vendor claim "200+ test cases in minutes"). Octomind scans the deployment after merge, discovers new flows, opens a PR with generated tests. Cypress "UI Coverage test generation" scaffolds a test for an untested element. BrowserStack Test Case Generator works from PRDs/user stories (vendor claim 90% faster).
- **Assertion suggestions while recording**: Cypress Studio AI watches DOM changes during recording and suggests assertions (visibility, text, values, attributes, URL); user keeps or drops each. https://docs.cypress.io/cloud/features/cypress-ai-features
- **mabl visual assertions**: LLM decides pass/fail from a screenshot rather than the DOM. GA for browser and mobile. (help.mabl.com excerpt)

### Self-healing locators

- BrowserStack LCA: rule-based attribute priority first, AI fallback second, **shows the healing reasoning**, warns heals can mask real bugs. https://www.browserstack.com/docs/low-code-automation/test-recording/browserstack-ai/ai-self-heal
- mabl: auto-heal only saved if the test then passes; heals surface as **Insights** with screenshot and element history; per-step "Disable auto-heal"; rollback element history or retrain. Advanced (GenAI) auto-heal runs only when standard strategies fail, and **fails the step when confidence is low** with an explanation. Notably, "is present" assertions that heal to a different element produce false passes, so assertions can opt out. (help.mabl.com excerpts: https://help.mabl.com/hc/en-us/articles/19078598947092-Reviewing-auto-heals , https://api.help.mabl.com/docs/assertions-and-auto-heal)
- Stagehand: cached `act()` replays deterministically with self-healing off; if the recorded selector no longer resolves it falls back to LLM inference. https://docs.stagehand.dev/v4/best-practices/caching
- cy.prompt: regenerate only the failing step; console logs report self-healed steps.

For a monitor, silent healing is dangerous: the point of an alert is to say the page changed. The right model is mabl's/BrowserStack's: never heal assertions; heal locators only as a *proposed diff* to the test file with reasoning, shown on the failed run, applied by a human (or auto-applied with an explicit per-check policy and an audit trail).

### "act / extract / observe" primitives (Stagehand) and agent replay

- `act("click the login button")`, `extract(instruction, zodSchema)`, `observe("find submit buttons")` returning candidate actions/selectors; deterministic `page.goto/click/type/locator/screenshot` alongside. `observe` returns selectors you pass to `page.locator(...)` so credentials never reach the model. No Playwright dependency in v4 (raw CDP). https://docs.stagehand.dev/ , https://github.com/browserbase/stagehand
- Cache key = instruction + page content + options + URL (model excluded). `metadata.cache.status` HIT/MISS/DISABLED with `missReason`; hit reports tokens saved. Threshold of identical results before serving hits. Calls with credential variables should disable cache. Server-side only (Browserbase). https://docs.stagehand.dev/v4/best-practices/caching
- Browser Use: OSS `Agent(task, llm, browser)`, `Tools()` with `@tools.action`, `history.final_result()`; `is_successful` is self-reported, "verify important external actions yourself". Cloud v4: `POST /api/v4/runs`, `POST /api/v4/browsers` returns `cdpUrl` + `liveUrl`, `secretBindings.allowedDomains`, `proxyCountryCode`, opt-in MP4 recording, public share URL (`GET /api/v4/sessions/{id}/share`), **Skills** = "custom API endpoint built from a recording or agent prompt", deterministic, $0.02/call. Workflow Use (deterministic workflows with LLM fallback per failed step) is "very early". https://docs.browser-use.com/ , https://github.com/browser-use/browser-use , https://github.com/Zalos-io/workflow-use

For ferricheck: the "AI explores, then freezes into deterministic code" pattern (Stagehand cache, Browser Use Skills, cy.prompt eject, Playwright generator) is the consensus. ferricheck's draft flow should end in a ferridriver test file, never in runtime LLM calls on every scheduled run. Optional: expose `observe`-style "what can I do here" to the drafting LLM through ferridriver's aria snapshot rather than screenshots.

## 2. Live and interactive control

- **Browserbase live view**: `bb.sessions.debug(id)` returns `debuggerFullscreenUrl` (and `debuggerUrl` with browser chrome); iframe it with `sandbox="allow-same-origin allow-scripts"`; interactive by default, read-only via `pointer-events: none`; one URL per tab in `pages[]`, refetch on new tab; `&navbar=false`; iframe posts `browserbase-disconnected`; mobile viewport works but virtual keyboard isn't supported (forward keys yourself). https://docs.browserbase.com/features/session-live-view
- **Browser Use live view**: `liveUrl`, no frame restrictions, `theme=light|dark`, `ui=false`. Public share link. https://docs.cloud.browser-use.com/tips/live-view/iframe-embed
- **Steel** warns its debug URLs are unauthenticated: anyone with the URL can view and drive the session. https://docs.steel.dev/overview/sessions-api/embed-sessions/live-sessions
- **Recordings**: Browserbase moved *off* rrweb to video because DOM reconstruction "can look right while being subtly wrong"; Session Inspector plays video at 0.5x to 4x with timeline and network; up to 10 tabs as separate streams; HLS Session Replay API for embedding. https://browserbase.com/blog/session-recordings , https://docs.browserbase.com/features/session-replay . Cypress Test Replay is the counter-example (DOM capture, inspectable elements, but no Firefox/WebKit, no WebSockets/SSE, no storage). https://docs.cypress.io/cloud/features/test-replay
- **Auth state reuse**: Browserbase Contexts persist the Chromium user data dir (cookies incl. session cookies, localStorage, IndexedDB, sessionStorage, service workers, autofill, permissions; not HTTP cache), `persist: true|false`, encrypted at rest, one context per site/login, don't share concurrently. Login once by hand through live view. https://docs.browserbase.com/features/contexts
- **Pause/step**: BrowserStack Automate "interactive session" for Playwright: add a breakpoint, open the session in the dashboard, "Start an interactive session" from the video area, drive the remote browser; idle timeout 90 s, max 300 s via `browserstack.idleTimeout`; manual changes that break assertions mark the run FAILED. https://www.browserstack.com/docs/automate/playwright/interactive-session
- **Transport**: CDP `Page.startScreencast` (format jpeg/png, quality, maxWidth, maxHeight, everyNthFrame; experimental) emits `Page.screencastFrame` (base64 data + metadata) that must be acked with `Page.screencastFrameAck`; input goes back with `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent`. https://chromedevtools.github.io/devtools-protocol/tot/Page/ . Playwright 1.59 adds a `page.screencast` API with action annotations, chapters and "video receipts" from agents; 1.61 adds a cursor option. ferridriver already has `start_screencast` across backends, so a WebSocket relay from runner to browser tab is the cheapest live view (no VNC, no Xvfb).
- **"Run in a cloud browser now" from the editor**: Checkly keeps traces and video for every editor-initiated run, but only failures for scheduled runs. https://www.checklyhq.com/docs/browser-checks/playwright-test/ . KaneAI/Reflect author entirely in the cloud browser.

For ferricheck: a "Run now" button in the check editor that streams screencast frames plus the step log live, then lands on the normal run page, covers 90% of the value. Interactive control (click into the live view) is needed for the recorder and for "log in once to capture storageState"; it must be authenticated and scoped to the run's owner, never a bearer URL.

## 3. Code editor UX in competitors

- Playwright UI mode and trace viewer embed a code view with search (1.58), JSON pretty-printing in network (1.58/1.60), "Open in VS Code", "Copy prompt" on errors (1.56), system theme (1.58).
- Playwright VS Code: live locator highlighting (click a locator in code, element highlights in the open browser), pick locator, record at cursor, Fix with AI next to failures, inline expected/received and call log. https://playwright.dev/docs/getting-started-vscode
- Checkly: code-first (CLI, Terraform/Pulumi) with an in-app editor page; no source confirms its editor component. Playwright Check Suites reuse a whole Playwright project 1:1 (config, storageState, projects, npm deps). https://www.checklyhq.com/blog/playwright-check-suite-launch
- Cypress cy.prompt: "Generated Cypress code" dialog with eject.
- KaneAI: slash menu in the authoring box for variables, secrets, API calls.
- Elastic Synthetics' UI script editor exposes `params` and `mfa.totp()` inside steps. https://www.elastic.co/guide/en/observability/current/synthetics-mfa.html

What a ferricheck editor needs, in order: syntax highlighting; autocomplete, hover and diagnostics from `@ferridriver/test/index.d.ts`; `process.env.NAME` completion from the check's declared secrets/variables (generate a tiny `env.d.ts` per check); a diff view for AI-proposed changes (draft, heal, "fix this failure"); format on save (the repo formats with the oxfmt CLI, so either a server endpoint or prettier standalone in a worker); later, multi-file (shared helpers/fixtures as a project-level library file) like Ghost Inspector modules and Reflect segments.

## 4. Results UX (additions to run-detail research)

- **Playwright trace viewer** panels: actions with Before/Action/After DOM snapshots (Action marks the node and click point), filmstrip timeline with range selection that filters console and network, Call, Log (auto-wait steps), Errors (red line on timeline), Console, Network (sortable, headers/bodies), Source, Attachments (diff/actual/expected with slider), Metadata. 1.63 "Display Aria" mode shows screenshot beside aria snapshot. trace.playwright.dev loads traces fully client-side, `?trace=<URL>`. https://playwright.dev/docs/trace-viewer . ferridriver embeds this exact app.
- **mabl per-step tabs**: Screenshots (before step), activity log, Network, DOM (after finding the element, before acting), Performance (Speed Index per step with history across recent runs), Variables, Console, Accessibility, Step trace (open in Chrome DevTools Performance). Exportable artifacts per step, CLI `mabl test-runs export --types ...`. ML anomaly detection on page-load trend; release-level widget for worst regressions. https://api.help.mabl.com/docs/browser-test-output , https://api.help.mabl.com/docs/monitor-app-performance-over-time
- **Variables tab** (mabl) is worth copying: show extracted values per step, with secrets redacted.
- **Flake**: Cypress defines flaky = passes and fails across retries with no code change; flake rate = runs with a flaky test / runs in window; bands Low (>0-10%), Medium (>10-50%), High (>50%); failure rate and flake rate charted separately (a test can have 0% failure and still flake). https://docs.cypress.io/cloud/features/flaky-test-management . LambdaTest counts Passed-to-Failed / Failed-to-Passed transitions in a sliding window. BrowserStack auto-tags Flaky, Always Failing, New Failure, Performance Anomaly with custom rules. https://www.browserstack.com/test-reporting-and-analytics
- **Failure clustering**: BrowserStack "Unique errors" (debug only the unique causes). Cypress "common errors" in the flaky details panel.
- **AI root cause**: BrowserStack Test Failure Analysis agent classifies Product / Automation / Environment, shows RCA summary, error summary, log evidence, confidence, impact, how to fix. https://www.browserstack.com/docs/test-reporting-and-analytics/agents/test-failure-analysis . LambdaTest AI RCA separates primary cause from cascading symptoms and tracks recurrence. Cypress Error Summaries (plain-language, free) and Test Intent summaries. mabl's results summary agent reads screenshots, logs, DOM snapshots and prior runs going back days.
- **Visual diffs**: Percy baseline = latest approved snapshot on the branch line; approve per build, per group of matching changes, or per snapshot; "request changes" carries forward while the diff matches; Intelli-ignore for carousels/ads; Visual Review Agent filters pixel noise (vendor claim 3x faster). https://www.browserstack.com/docs/percy/visual-testing-workflows/baseline-management/understand-baseline
- **Video vs DOM replay**: Browserbase chose video for fidelity; Cypress chose DOM for inspectability. Playwright traces give both (screencast frames + snapshots), which is what ferridriver already records.

## 5. Automation and API surface

- **REST + OpenAPI**: Browserbase ships `openapi.v1.yaml`; Browser Use v4 REST with `X-Browser-Use-API-Key`; BrowserStack LCA API lists projects/tests, build results, artifacts, rerun failed, file bugs. ferricheck already generates `openapi.json`.
- **CLI**: Cypress `cy-cloud replay info|timeline` returns a filterable JSON timeline of commands/network/logs around the failure (agent-friendly). Playwright `npx playwright trace` explores traces from the CLI (1.59), `playwright-cli show` dashboards bound browsers. mabl CLI exports artifacts. ferridriver has `trace` and `mcp` commands already.
- **MCP**: BrowserStack MCP server, Cypress Cloud MCP, Browserbase hosted MCP, Playwright bundled MCP (1.62). An MCP server over ferricheck's API (list checks, last run, failure summary, trigger run) is now table stakes.
- **CI integrations**: GitHub PR checks/comments with a flakiness section, GitLab/Bitbucket commit status `cypress/flake` that can block merges, Slack/Teams on flaky runs (Cypress). BrowserStack quality gates. Percy updates PR status on approval.
- **Webhooks**: Cypress, Ghost Inspector ("Notifications & Alerts"). ferricheck already has egress-checked webhooks.
- **Suites, scheduling, parallelism**: Ghost Inspector Suites + "Advanced scheduling"; Website Scanner daily/weekly/monthly with sitemap URL extraction; Cypress orchestration (parallelization, load balancing, spec prioritization running recently failed first, auto cancellation, rerun optimization). Playwright 1.63 test locks (named shared resources can't run concurrently), 1.64 `--shuffle` to find order-dependent tests.
- **Environments and variables**: BrowserStack LCA single variables page, no nested variables, masked secrets importable into API steps; Ghost Inspector data-driven testing (CSV rows); Reflect parameters; Datadog global variables including an "MFA Token" type.
- **Device/browser matrix, geolocation, throttling**: Ghost Inspector "Browsers, screens & geolocations"; Reflect device profiles; Browser Use `proxyCountryCode`; Browserbase proxies; Checkly 20+ locations; codegen `--device/--geolocation/--timezone/--lang`.
- **Auth state reuse**: Playwright storageState (`--save-storage`), Browserbase Contexts, Checkly Check Suites honour storageState and globalSetup. Playwright 1.61 adds a virtual WebAuthn passkey API (`Credentials`) and a Web Storage API.
- **File uploads**: Reflect records uploads in the cloud browser; BrowserStack Automate has a file-upload doc; Browser Use v4 "workspaces" hold files restored into the browser.
- **2FA / OTP / email**: TOTP from a stored secret is universal: mabl credential with secret or QR upload then an "MFA authenticator code" step (no SMS, WebAuthn, Okta Verify QR); Datadog "MFA Token" global variable from secret or QR; Elastic `mfa.totp()` and `params.MFA_SECRET`; BrowserStack LCA TOTP (July 2026). Generate the code at the moment of fill. Email: Ghost Inspector built-in inbox (`email.ghostinspector.com/<name>`) or Mailosaur; BrowserStack temporary per-test inbox + "Open email" step with value extraction; Reflect Email/SMS. https://docs.ghostinspector.com/check-email/ , https://docs.datadoghq.com/synthetics/guide/browser-tests-totp , https://help.mabl.com/docs/mfa-authenticator-login
- **Website Scanner** (BrowserStack): accessibility (incl. PDFs), visual, broken links, performance (beta), responsive (beta), form scanner, spell checker; sitemap extraction; behind-login; schedules with email + trend graphs. https://www.browserstack.com/docs/website-scanner/overview/what-is-website-scanner . A crawl-based "site health" check type is a natural ferricheck extension of the performance check.

## 6. UI patterns worth copying

1. Run page opens on the failure: failing step, its screenshot, error in plain language, then evidence tabs (already the direction of `run-detail.md`).
2. Timeline with range selection that filters console and network (Playwright). One time axis for steps, screenshots, requests.
3. Before/after per step with the acted-on element and click point marked (Playwright Action snapshot).
4. Per-step history sparkline (mabl Speed Index across recent runs of the same step).
5. Flaky as its own state, separate from failing, with rate bands and a filter (Cypress, BrowserStack auto-tags).
6. "Unique errors" grouping across checks and runs (BrowserStack).
7. AI diagnosis card with category (product / script / environment), evidence quotes linked to log lines, confidence, and a proposed fix as a diff (BrowserStack TFA + cy.prompt eject).
8. Heal/suggestion inbox ("Insights"), never silent (mabl).
9. Approve visual changes per group, not only per snapshot (Percy).
10. Live view embedded beside the step log during "Run now" (Browserbase/Browser Use), with theme param matching the app and a disconnect event.
11. "Copy prompt" on an error (Playwright 1.56) so users can paste context into their own agent.
12. Editor-initiated runs keep full artifacts regardless of outcome; scheduled runs keep failure artifacts (Checkly).

## 7. Editor component choice for the web app (React 19, TanStack Start, Tailwind v4/shadcn)

| | Monaco (`@monaco-editor/react` 4.x) | CodeMirror 6 (`@uiw/react-codemirror` 4.25) |
|---|---|---|
| Size | Wrapper 4.7 KB gz; the editor itself is MBs: ~2.5 MB `editor.main` (old AMD build) and ~4.6-4.8 MB `ts.worker`. Importing anything from `monaco-editor` root pulls everything. Sourcegraph cut its JS download 43% (to 3.4 MB) by dropping Monaco. | `codemirror` 6.0.2 basic setup 119 KB gz; `@codemirror/lang-javascript` 6.2.5 129 KB gz (bundlephobia counts shared deps in both, so together ~150-200 KB gz); wrapper 53 KB gz. TS intelligence adds the TypeScript compiler in a worker (~3 MB+ min, lazy). |
| SSR | Touches `window`/`document`; must be client-only. Default loads from jsDelivr CDN; local bundling needs `loader.config({ monaco })` and Vite `?worker` imports. AMD deprecated (0.53+). 0.55 moved `languages.typescript` to top-level `monaco.typescript` (breaking). | Import is SSR-safe; view is created on mount. Wrap in `<ClientOnly>` from `@tanstack/react-router` anyway and render a static highlighted fallback. |
| TS intellisense with custom .d.ts | Best out of the box: `monaco.typescript.typescriptDefaults.addExtraLib(dts, 'file:///node_modules/@ferridriver/test/index.d.ts')`, compiler options, multi-model via `path` prop. Same engine as VS Code. | Needs assembly: `@typescript/vfs` env in a worker + extensions for completion, lint, hover. `@valtown/codemirror-ts` provides exactly that (tsSync, tsLinter, tsHover, tsAutocomplete, tsGoto) but was archived 2025-09-19 (community PRs still accepted). Alternative: `@codemirror/lsp-client` (official, transport-agnostic) talking to a TS language server in a worker (demo: andy0130tw/codemirror-lsp-client-demo with vtsls), or vendor the ~300 lines of codemirror-ts. Custom .d.ts = `env.createFile(path, dts)`. |
| Theming | `monaco.editor.defineTheme` with hex colours; theme is global per page (`setTheme` affects all editors). Tailwind `oklch()` tokens must be converted to hex and re-applied on light/dark toggle. | `EditorView.theme({...})` is CSS-in-JS and accepts `var(--background)` etc., so one theme follows shadcn tokens and `next-themes` class switching without reconfiguration. `HighlightStyle` can also map tokens to CSS vars. |
| Mobile | README FAQ: mobile browsers not supported ("No"). | Works on mobile (contenteditable); Replit moved to CM6 for mobile first, then desktop. |
| Diff view | Built-in `DiffEditor`. | `@codemirror/merge` (side-by-side and unified), `react-codemirror-merge`. |
| Multi-file | Models keyed by URI, shared TS project. | Multiple `EditorState`s; TS worker env holds all files. |

Others: **modern-monaco** (esm.sh) wraps Monaco with Shiki highlighting and a lazy mode that pre-highlights then loads the core; under active development, API may change. **`@codingame/monaco-vscode-api`** gives the full VS Code workbench, far too heavy here. **Ace** is legacy.

**Recommendation: CodeMirror 6.** Reasons specific to ferricheck: (1) theming via CSS variables is the only option that tracks the existing oklch shadcn tokens and `next-themes` dark class without a parallel hex palette; (2) SSR-safe import and small default footprint suit TanStack Start, where the editor appears on one route; (3) mobile matters for an on-call product (viewing and small edits from a phone); (4) the diff view needed for AI drafts and heal proposals exists as `@codemirror/merge`. The cost is TS intellisense: plan a lazy-loaded TS worker (`@typescript/vfs` + a vendored copy of codemirror-ts's extensions, or `@codemirror/lsp-client` against a worker language server) fed with ferridriver's generated `index.d.ts` and a per-check `env.d.ts`. Ship highlighting + `@codemirror/lang-javascript` (TS mode) first, intellisense second. Pick Monaco only if VS Code-identical intellisense matters more than mobile and theming; if so, load it with `<ClientOnly>` and local bundling, never the CDN default (CSP and offline self-hosting).

## 8. Read-only highlighting (JSON, JS/TS, HTTP headers)

- **Shiki** (v4.5): TextMate grammars, VS Code-accurate; ESM-only; `codeToHtml`/`codeToHast`; transformers and decorations APIs (highlight a line, mark the asserted JSON key). Dual themes: `themes: { light, dark }` emits `--shiki-dark` vars; with `defaultColor: false` all colours come from CSS, so `html.dark .shiki span { color: var(--shiki-dark) }` follows the app's dark class. JS regex engine (`createJavaScriptRegexEngine` from `shiki/engine/javascript`) avoids the 231 KB-gz Oniguruma WASM; all built-in languages supported since 3.9.1; needs ES2024 `v` flag for full coverage. Sizes (measured at v1.1.6): `shiki/core` 34 KB gz, full bundle 1.3 MB gz, so use the fine-grained `createHighlighterCore` with only `json`, `typescript`, `javascript`, `http`, `shellscript`. Can run server-side in a TanStack Start loader/server fn and ship HTML only. https://shiki.style/guide/ , https://shiki.style/guide/dual-themes , https://shiki.style/guide/regex-engines
- **CodeMirror static**: `highlightCode` from `@lezer/highlight` with the same parser and `HighlightStyle` as the editor; zero extra grammar cost once CM6 is in the bundle; output styled by the same CSS vars. No first-party HTTP grammar (headers are trivial to render as a two-column list anyway).
- **Prism**: small, regex-based, `http` and `json` grammars, but v1 is in maintenance and v2 has been unreleased for years.
- **highlight.js** v11: auto-detection, `http` grammar, ~larger core; auto-detect is unnecessary when the content type is known.

**Recommendation:** use CodeMirror's static highlighter (`highlightCode` + the editor's `HighlightStyle`) for JS/TS/JSON so the run page and the editor look identical and share one bundle, and render HTTP headers as a key/value table rather than highlighted text. If server-rendered highlighting of large response bodies or a richer language set becomes necessary, Shiki with `shiki/core`, the JS regex engine and dual-theme CSS variables is the upgrade path; it is the best of the standalone highlighters. Skip Prism and highlight.js.

## Sources (beyond those inline)

- Playwright release notes 1.56-1.64: https://playwright.dev/docs/release-notes
- Playwright UI mode: https://playwright.dev/docs/test-ui-mode
- Stagehand: https://docs.stagehand.dev/
- Browserbase: https://docs.browserbase.com/ , https://docs.browserbase.com/features/session-recording
- Browser Use live preview: https://docs.browser-use.com/cloud/browser/live-preview
- BrowserStack AI agents launch: https://www.browserstack.com/press/browserstack-launches-suite-of-ai-agents-to-redefine-software-quality-at-scale
- BrowserStack Low Code: https://www.browserstack.com/low-code-automation
- Percy: https://www.browserstack.com/percy
- LambdaTest AI RCA: https://www.lambdatest.com/support/docs/analytics-ai-root-cause-analysis/ ; KaneAI: https://www.lambdatest.com/support/docs/getting-started-with-kane-ai/
- Octomind reviews: https://bug0.com/knowledge-base/what-is-octomind , https://qaskills.sh/blog/octomind-ai-testing-guide-2026
- QA Wolf: https://www.qawolf.com/service/qa-automation-services
- Cypress Cloud: https://docs.cypress.io/cloud/get-started/introduction
- Reflect: https://smartbear.com/product/reflect/
- Monaco: https://github.com/microsoft/monaco-editor (FAQ on mobile), https://github.com/suren-atoyan/monaco-react , changelog https://cdn.jsdelivr.net/npm/monaco-editor@0.56.0/CHANGELOG.md , size discussion https://github.com/microsoft/monaco-editor/discussions/3719
- Sourcegraph migration: https://sourcegraph.com/blog/migrating-monaco-codemirror ; Replit: https://replit.com/blog/codemirror , https://blog.repl.it/codemirror-mobile
- codemirror-ts: https://github.com/val-town/codemirror-ts ; lsp-client demo: https://discuss.codemirror.net/t/show-and-tell-codemirror-lsp-client-with-patched-ts-language-server-running-in-web-workers/9337
- @uiw/react-codemirror: https://github.com/uiwjs/react-codemirror
- modern-monaco: https://cdn.jsdelivr.net/npm/modern-monaco@0.4.2/README.md
- Bundle sizes: https://bundlephobia.com/package/codemirror , https://bundlephobia.com/package/@codemirror/lang-javascript , https://bundlephobia.com/package/@uiw/react-codemirror
- TanStack Start ClientOnly: https://tanstack.com/start/latest/docs/framework/react/guide/code-execution-patterns
