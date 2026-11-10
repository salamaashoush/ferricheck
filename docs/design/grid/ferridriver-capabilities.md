# ferridriver capabilities for a remote test grid

An inventory of what ferridriver offers today for running whole suites
remotely and at scale, written as input to the ferricheck grid design (CI
runs JS/TS specs and Cucumber suites sharded across remote workers, agents
drive remote browser sessions, tunnels reach customer networks).

Studied at ferridriver commit `f1930819`, which pins ferrijs at git rev
`12e5692`. Paths are relative to the ferridriver repository unless prefixed
`ferrijs/`. Every behaviour below was read from code; where docs disagree
with code, the code is reported and the disagreement noted.

## 1. Test runner (`ferridriver-test`, `ferridriver test`)

### Discovery and collection

- Rust tests register through `inventory` (`crates/ferridriver-test/src/discovery.rs:19-36`) and are grouped into suites by module path (`discovery.rs:105-200`). Rust tests carry no line number (`discovery.rs:122`).
- JS/TS discovery is `discover_test_files` (`crates/ferridriver-testjs/src/lib.rs:90-129`): `testMatch` globs joined to `testDir` (or cwd), `testIgnore` checked against relative and absolute paths, results sorted and de-duplicated (`lib.rs:126-127`). Defaults are `**/*.spec.ts` and `**/*.test.ts` (`lib.rs:480`); positional file arguments replace `testMatch` (`lib.rs:521-523`).
- Collection bundles every spec into one module, evaluates it once in a throwaway collection VM and snapshots the registered tests (`crates/ferridriver-testjs/src/lib.rs:411-456`). Each worker VM re-evaluates the same bytecode and must register the same number of tests, or it fails (`lib.rs:184-201`).
- File and line for JS tests come from the source map; the suite key is `file::outer::inner` (`crates/ferridriver-testjs/src/translate.rs:659`, `:670-679`).
- `--list` exists (`crates/ferridriver-cli/src/cli/test.rs:37-39`) but prints plain text only: `"  {full_name}"` per test then a count, exit 0 (`crates/ferridriver-test/src/runner.rs:1217-1228`). No id, line, project, tags or repeat index. The global `--json` does not apply to suite output. With projects configured, each project prints an unlabelled list, and web servers start before listing (`runner.rs:802-839`). `FERRITEST_LIST` also enables listing (`crates/ferridriver-test/src/config.rs:242-244`).
- A stable id exists: `TestId::stable_id(project)` is `sha1(file)[..20]-sha1("[project=P]" + file + titles joined by 0x1E + optional " (repeat:N)")[..20]` (`crates/ferridriver-test/src/model.rs:93-103`). It is used for trace names, reporter exclusions, the JSON report `id`, and the UI test-server `testIds` filter (`crates/ferridriver-test/src/test_server/driver.rs:466-469`). The CLI never prints it and cannot filter by it.
- `full_name` (title path joined with ` > `, starting with the file path) is the key for grep, shard, and rerun (`model.rs:40-42`, `:72-82`). The file part is relative to the process cwd, or absolute when the spec sits outside it (`crates/ferridriver-testjs/src/translate.rs:34-41`).
- Dead code: `find_test_files` (`discovery.rs:207-237`) has no caller and `apply_filters` is an empty placeholder (`discovery.rs:240-245`).

### Filtering

- `-g/--grep`, `-G/--grep-invert` (`crates/ferridriver-cli/src/cli/test.rs:17-23`): case-insensitive regex over `full_name`, falling back to substring on an invalid regex (`discovery.rs:248-273`). CLI grep replaces config and project grep (`runner.rs:1145-1157`).
- `--tag` takes one value and matches exactly (`discovery.rs:371-382`). Title tags keep their `@` (`crates/ferridriver-testjs/src/translate.rs:583-610`), so `--tag smoke` does not match a test titled `@smoke`. No tag expressions for `test`. Project `tag` lists require all tags (`runner.rs:2730-2733`).
- `file:line` positional arguments are not supported: arguments are globbed as paths (`crates/ferridriver-testjs/src/lib.rs:108-113`). Only the UI server parses locations, and it drops the line (`driver.rs:652-672`).
- No filter by test id on the CLI. The Rust harness has `FERRITEST_ID_FILE` (exact full-name alternation, `crates/ferridriver-test/src/config.rs:225-232`).
- `--project` is repeatable, case-insensitive, supports `*`, errors on an unknown literal, and excludes `default: false` projects when unset (`runner.rs:2525-2587`).
- `--last-failed` reads `outputDir/@rerun.txt` and matches on `file:line` or full name (`runner.rs:1186-1189`, `discovery.rs:342-368`). The always-on rerun reporter (`crates/ferridriver-test/src/reporter/mod.rs:771-775`) never clears the file on a green run (`crates/ferridriver-test/src/reporter/rerun.rs:36-38`).
- `--only-changed` is parsed and stored (`crates/ferridriver-cli/src/commands/test.rs:33`) but nothing reads it; `git_info::changed_files` has no caller (`crates/ferridriver-test/src/git_info.rs:49-53`).
- `--forbid-only` exits 1 on any `.only` (`discovery.rs:292-310`, `runner.rs:1172-1180`).
- Project `testMatch`/`testIgnore` appear ineffective for TS specs: discovery runs once with the top-level config (`crates/ferridriver-testjs/src/lib.rs:569`) and `filter_plan_for_project` applies only testDir, grep and tag (`runner.rs:2697-2739`).

### Sharding

- `--shard X/N` (`crates/ferridriver-cli/src/cli/runner.rs:45-48`, parsed at `crates/ferridriver-config/src/test.rs:1391-1413`).
- Per test, `FxHash(full_name) % N == X-1` (`crates/ferridriver-test/src/shard.rs:11-26`). Deterministic for a fixed cwd, unbalanced (hash modulo, no weighting), and independent of other tests.
- Applied before `repeatEach` expansion, so repeats share a shard (`runner.rs:1168-1169`). The project is not in the key, so a test lands on the same shard in every project (`runner.rs:854`).
- `describe.serial` groups are split across shards, because the filter runs per test inside the suite (`shard.rs:20-22`).
- Because the key contains the cwd-relative path, two machines with different working directories assign shards differently.

### Workers and parallelism

- `-j/--workers N|N%` (`crates/ferridriver-cli/src/cli/runner.rs:23-26`), default half the logical cores (`crates/ferridriver-config/src/test.rs:471-476`), env `FERRIDRIVER_WORKERS`, capped at the test count (`runner.rs:1231`).
- Workers are tokio tasks in one process, not subprocesses (`runner.rs:1526-1567`). Each worker lazily launches its own browser (`runner.rs:2854-2865`, `:2992-3030`); watch and UI modes share one browser (`runner.rs:1504-1508`).
- Each test gets a fresh context and page (`crates/ferridriver-test/src/worker.rs:254-286`), disposed at test end (`worker.rs:359-382`). An optional per-worker context pool, `contextPrewarm`, defaults to 0 (`crates/ferridriver-config/src/test.rs:665-675`, `:1582`). No page reuse across tests.
- One QuickJS VM per worker slot, sharing one compiled bundle (`crates/ferridriver-testjs/src/lib.rs:291-350`); rebuilt after a force-halt (`lib.rs:365-373`). A VM keeps `globalThis` and module state across the tests that worker runs.
- Non-serial suites enqueue one work item per test; serial suites go to one worker as a batch and skip the rest after a failure (`runner.rs:1407-1456`, `worker.rs:1333-1393`). Workers pull from a shared queue, so test-to-worker assignment is not fixed (`crates/ferridriver-test/src/dispatcher.rs:1-4`).
- `fullyParallel` is a config and project field but the scheduler never reads it (`crates/ferridriver-config/src/test.rs:573`, `:1257`); behaviour is always per-test parallel for non-serial suites.
- Multi-project runs share a global worker semaphore; `maxParallelProjects` and per-project `workers` cap it (`runner.rs:907-918`, `:994-1004`).
- `worker_index` and `parallel_index` exist on the outcome (`worker.rs:1649-1650`); no `TEST_WORKER_INDEX`/`TEST_PARALLEL_INDEX` env vars.
- A new worker (and browser and VM) starts only when the `repeatEach` index changes (`worker.rs:1202-1206`); there is no restart after a failing test.
- `--shuffle [SEED]` sorts work items by sha256(seed, file, key) (`runner.rs:2666-2680`); a bare `--shuffle` seeds from the clock (`crates/ferridriver-cli/src/commands/test.rs:19-29`), recorded as `shuffleSeed` metadata.

### Retries, outcomes, timeouts, fail-fast

- `--retries`, config default 0, env `FERRIDRIVER_RETRIES`, per-test override (`crates/ferridriver-cli/src/cli/test.rs:41-43`, `crates/ferridriver-config/src/test.rs:1526`). `retryStrategy` is `immediate` or `isolated` (`test.rs:1170-1180`).
- Bug: `Dispatcher::retry_shared` re-queues with `timeout: None`, `retries: None`, `expected_status: Pass`, `use_options: None`, `SuiteMode::Parallel`, keeping only lock annotations (`crates/ferridriver-test/src/dispatcher.rs:107-128`). A retry therefore loses its per-test timeout, `test.fail()` expectation, slow/skip/tag annotations and `test.use` options, and a serial-suite retry runs alone.
- Statuses: passed, failed, timedOut, skipped, flaky, interrupted (`model.rs:1676-1724`); outcomes expected/unexpected/flaky/skipped (`model.rs:1737-1788`). Flaky counts as passed unless `failOnFlakyTests` (`runner.rs:1700-1710`, `:1758-1769`).
- `--repeat-each` clones suites with `repeat_each_index` (`model.rs:247-264`).
- Timeouts: test 30000 ms default (`crates/ferridriver-config/src/test.rs:1521`), slow x3 (`worker.rs:1626-1637`), fixtures plus beforeEach plus body share the budget (`worker.rs:1721-1757`); expect 5000 ms (`test.rs:352`); action and navigation from `use` (`worker.rs:186-193`); `globalTimeout` exits 1 on expiry (`runner.rs:586-597`) but has no flag on `ferridriver test`.
- `--max-failures N` and `--fail-fast` stop the dispatcher and drop queued work (`runner.rs:1577-1581`, `:1636-1655`, `dispatcher.rs:141-146`). `-x` exists only in the Rust harness.

### Exit codes of `ferridriver test`

- 0: every outcome expected or flaky; zero tests after filtering (`passWithNoTests` is not consulted on this path, `runner.rs:1212-1215`); `--list`; a JS reporter's `onEnd` returning passed.
- 1: any unexpected outcome; flaky with `failOnFlakyTests`; forbid-only; failed project dependency; no test files without `passWithNoTests` (`crates/ferridriver-testjs/src/lib.rs:571-574`); bundle or collect error; webServer, global setup, launch plan or instance resolution failure; global timeout; reporter preprocess failure; config or flag errors. Anyhow errors exit 1 via `crates/ferridriver-cli/src/error.rs:31-65`.
- 2: clap usage errors only.
- No distinct code for interrupted or timed-out runs, and no SIGINT handling outside UI modes (`runner.rs:2132`).

### Config

- Formats TOML, YAML, JSON, and TS/MTS/JS/MJS, layered machine, user, git root, cwd, local, `-c`, env (`crates/ferridriver-config/src/layer.rs:12-31`, `:62-91`). Keys are camelCase (`crates/ferridriver-config/src/test.rs:533`).
- `TestConfig` (`test.rs:532-682`, defaults `:1512-1586`), `ProjectConfig` (`:1233-1295`), `WebServerConfig` (`:1329-1347`), `BrowserConfig` with `use` (`:686-736`), `ContextConfig` (`:782-850`), `CliOverrides` (`:1419-1510`).
- Projects: name, testMatch, testIgnore, testDir, browser, use, outputDir, snapshotDir, retries, timeout, repeatEach, fullyParallel, grep, grepInvert, dependencies, teardown, default, workers, metadata, tag, expect, features, steps, tags. Dependencies must pass; teardown runs after its parent regardless (`runner.rs:744-795`).
- webServer is a list; servers start in order, `reuseExistingServer` probes the URL, readiness is HTTP 200-403 with backoff until `timeout` (`crates/ferridriver-test/src/server.rs:111-125`, `:186-193`, `:384-428`). The first server's URL becomes `FERRIDRIVER_BASE_URL` when no `baseURL` (`runner.rs:1267-1280`).
- `globalSetup`/`globalTeardown` are config strings that are never executed; only programmatic Rust hooks run (`test.rs:569-570`, `runner.rs:1343-1378`).
- `preserveOutput` defaults to `always`, so `outputDir` is never wiped between runs (`test.rs:1568`), unlike Playwright.

### Flags of `ferridriver test`

- Own: positional files, `-g`, `-G`, `--tag`, `--last-failed`, `--only-changed`, `--list`, `--retries`, `--timeout`, `--max-failures`, `--repeat-each`, `--shuffle`, `--forbid-only`, `--module-alias` (`crates/ferridriver-cli/src/cli/test.rs:14-71`).
- Shared runner: `--project`, `-j`, `-u`, `--ignore-snapshots`, `--shard`, `--fail-fast`, `--reporter`, `--add-reporter`, `--watch`, `--ui`, `--ui-port`, `--debug` (`crates/ferridriver-cli/src/cli/runner.rs:17-102`).
- Browser: `--browser`, `--backend`, `--headless`, `--headed`, `--executable-path`; `--connect`, `--auto-connect`, `--user-data-dir` are parsed but `apply_shared` never copies them (`crates/ferridriver-cli/src/commands/suite.rs:33-52`), so they do nothing for `test` or `bdd`.
- Absent on the CLI: `--global-timeout`, `--pass-with-no-tests`, `--fully-parallel`, `--no-deps`, `--trace`, `--video`, `--output`, `--list-files`. `CliOverrides` has trace and video fields (`crates/ferridriver-config/src/test.rs:1456-1457`) that no command sets.

## 2. Reporters, events, artifacts

### Reporters

- Built in (`crates/ferridriver-test/src/reporter/mod.rs:516-539`, factory `:548-778`): list (default, aliases terminal/bdd), line, dot, json (`results.json`), junit (`junit.xml`), null, blob (`report.zip`), github, html (single self-contained `report.html`), tap, tap-flat, teamcity, ctrf, markdown, perfetto, allure, progress, rerun (always on), cucumber-json, messages/ndjson, usage. `cucumber-html` only logs a warning (`mod.rs:706-712`). Unknown names warn rather than fail (`mod.rs:722-730`).
- Selection: `--reporter` (repeatable, replaces config) and `--add-reporter` (appends) (`crates/ferridriver-cli/src/cli/runner.rs:54-70`); config `[[test.reporter]]` entries `{name, options}` (`crates/ferridriver-config/src/test.rs:1098-1130`). Output path resolution: `FERRIDRIVER_<NAME>_OUTPUT_FILE`, then `outputFile`, then `outputDir`+`fileName` (env or option), then `<outputDir>/<default>` (`crates/ferridriver-test/src/reporter/base.rs:1005-1031`).
- Custom Rust reporters implement `Reporter` (`mod.rs:196-234`) via `TestRunner::add_reporter` (`runner.rs:383-386`) or a global `ReporterFactory` (`mod.rs:452-476`).
- Custom JS/TS reporters: a path-looking name is bundled and its default export instantiated, with Playwright V1/V2 hooks `onBegin`, `onTestBegin`, `onStepBegin/End`, `onStdOut/Err`, `onTestEnd`, `onError`, `onEnd`, `onExit` (`crates/ferridriver-script/src/reporter.rs:982-1154`, `:1303-1377`). Bare npm names are not resolved (`reporter.rs:147-149`). `merge-reports` never installs JS reporters (`crates/ferridriver-cli/src/commands/merge.rs:50-78`).

### Event model

- `ReporterEvent` (`crates/ferridriver-test/src/reporter/mod.rs:118-175`): RunStarted (total, workers, metadata, start time, preamble with config and suite tree), WorkerStarted, TestStarted (test id, project, attempt, worker), StepStarted and StepFinished (step id, parent, title, category, location, duration, error, metadata), TestOutput (stdout/stderr text), TestFinished (full `TestOutcome`, `model.rs:1792-1829`), RunError, WorkerFinished, RunFinished (counts, duration, status passed/failed/timedout/interrupted).
- No separate attachment event: attachments ride on `TestFinished.outcome.attachments` (`model.rs:1976-1988`).
- Delivery is a fan-out `EventBus` over unbounded mpsc drained by a `ReporterDriver` task, so reporters see events live (`mod.rs:319-439`).
- No built-in reporter streams machine-readable events while tests run. json serializes in `finalize` (`crates/ferridriver-test/src/reporter/json.rs:408-420`); blob buffers `events.jsonl` in memory and writes it in `finalize`, only inline resources go to the zip as they arrive (`crates/ferridriver-test/src/reporter/blob.rs:862-899`); messages buffers too (`crates/ferridriver-test/src/reporter/bdd/messages.rs:85-92`).
- Live JSON streams exist only for UI modes: the `--ui` websocket (`crates/ferridriver-test/src/ui_server.rs:737-819`), the Playwright test-server JSON-RPC with teleReporter events (`crates/ferridriver-test/src/test_server/mod.rs:1-23`, `tele.rs:1-20`), and the Rust harness NDJSON over `FERRITEST_UI_SOCK` (`crates/ferridriver-test/src/ui_wire.rs:1-31`).

### Blob reports and merge

- Blob is a zip of `events.jsonl` (one kebab-case-tagged `WireEvent` per line, first line a `Header {schema, shard_index, shard_total}`) plus `resources/<name>-<sha1[..16]><ext>` (`blob.rs:47-132`, `:733-764`, `:823-829`). `SCHEMA_VERSION = 4`; newer schemas are rejected, older replay (`blob.rs:36-47`, `:983-990`). `WireOutcome` round-trips the outcome (`blob.rs:148-186`); live step `subtitle`/`params` are dropped (`blob.rs:649-650`).
- `--shard` does not feed the blob header: shard index and total are set only through `shardIndex`/`shardTotal` reporter options (`mod.rs:615-628`), and the default name is `report.zip` for every shard (`mod.rs:611-613`), although help text says `report-N.zip` (`crates/ferridriver-cli/src/cli/mod.rs:350`).
- `ferridriver merge-reports [inputs...] [--reporter] [--output-dir]` (`crates/ferridriver-cli/src/cli/tools.rs:121-138`): collects `*.zip`, collapses all RunStarted/RunFinished pairs, sums totals, keeps the earliest start, takes the longest duration, any non-passed status wins, merges preambles, concatenates body events in shard order, exits non-zero on failure (`crates/ferridriver-cli/src/commands/merge.rs:66-211`). Duplicate attempts of the same test from different blobs are not reconciled.

### JSON and JUnit

- JSON follows Playwright's `JSONReport`: `{config, suites, errors, stats}`, one suite per file with flat specs (describe nesting lost), spec `id` is the stable id, per-attempt results with workerIndex, status, duration, errors with location, stdout/stderr, attachments by path or base64 (`json.rs:31-164`, `:219-342`). Secrets are redacted before writing (`json.rs:410-411`).
- JUnit: one `<testsuite>` per (project, file), testcase name is the title path joined with ` › `, `<failure>`/`<error>`, optional flaky/rerun elements, attachments announced as `[[ATTACHMENT|path]]` (`crates/ferridriver-test/src/reporter/junit.rs:96-356`).

### Output layout, traces, video, screenshots

- `outputDir` (default `test-results`) holds file reports directly. Per-test dir is `<outputDir>/<sanitized full title>[-<sha1(project)[..12]>][-repeatN]` (`crates/ferridriver-test/src/worker.rs:1013-1041`, `:1652-1655`), with `<name>-attempt<N>.trace.zip`, `.webm`/`.mp4`, `test-failed-attempt<N>.png`, `error-context-attempt<N>.md`, `downloads/` (`worker.rs:1000`, `:1786-1791`, `:2156-2163`, `:2235`). Suite hooks write to `__suite_hooks__/` (`worker.rs:1120`). Scratch traces live in `.playwright-artifacts-<worker>/` and are swept (`crates/ferridriver-test/src/artifacts.rs:18-45`).
- Trace, video: off, on, retain-on-failure, on-first-retry, on-all-retries, retain-on-first-failure, retain-on-failure-and-retries; screenshot: off, on, only-on-failure (default), on-first-failure (`crates/ferridriver-config/src/test.rs:28-221`). Config only; no CLI flags.
- Traces are Playwright trace format 8 (`crates/ferridriver/src/trace.rs:4-34`), secret-redacted (`worker.rs:2177`, `crates/ferridriver-trace/src/redact.rs`). `ferridriver trace view|show|ls` serves the vendored Playwright viewer offline or dumps text (`crates/ferridriver-cli/src/cli/trace.rs:16-40`, `crates/ferridriver-viewer/src/lib.rs:1-15`).
- Video on Chromium M153 and later comes from the browser's own encoder (`Page.startScreenRecording`, AV1 in MP4, `crates/ferridriver/src/backend/cdp/recording.rs`) and needs no `ffmpeg`. Other browsers need `ffmpeg` on `PATH` (VP8/WebM with libvpx, else H.264/MP4); their frames are buffered and encoded only when kept (`crates/ferridriver/src/ffmpeg.rs:1-80`, `crates/ferridriver/src/video.rs`).
- Per-test stdout/stderr capture covers only the JS console sink (`crates/ferridriver-testjs/src/lib.rs:172-181`) via `TestInfo::emit_output` (`model.rs:543-653`); Rust `println!` and child processes are not captured.

## 3. BDD (`ferridriver-bdd`, `ferridriver bdd`)

- Parsing uses the `gherkin` 0.16 crate (`crates/ferridriver-bdd/Cargo.toml:27`, `crates/ferridriver-bdd/src/feature.rs:194`). Background (feature then rule), Rule (becomes a describe level), Scenario Outline with tagged Examples, data tables, doc strings (media type dropped) are supported (`crates/ferridriver-bdd/src/scenario.rs:277-312`, `:404-484`). Each Examples row is its own test with playwright-bdd-style titles (`scenario.rs:94-157`).
- Steps: Rust `#[given]`/`#[when]`/`#[then]`/`#[step]` via `inventory` (`crates/ferridriver-bdd-macros/src/lib.rs:463-506`), regex or cucumber expressions (`cucumber-expressions` 0.5, `crates/ferridriver-bdd/src/expression.rs:110-155`), custom parameter types in Rust (no transformer) and JS (with transformer). 146 built-in steps across 18 files in `crates/ferridriver-bdd/src/steps/` (`lib.rs:42` says 109, `Cargo.toml:3` says 144). The CLI binary contains only built-in Rust steps; custom Rust steps need a `bdd_main!()` binary (`lib.rs:150-181`).
- JS/TS step files from `--steps` or `[test].steps` are bundled into one bytecode module (`crates/ferridriver-bdd/src/js.rs:205-250`) and loaded into one QuickJS VM per worker (`js.rs:924-948`). Globals: Given/When/Then/defineStep/And/But, bindSteps, Before/After/BeforeAll/AfterAll/BeforeStep/AfterStep, defineParameterType, setWorldConstructor, setDefaultTimeout (`crates/ferridriver-script/src/bindings/bdd.rs:64-531`). `@cucumber/cucumber` is a native module (`crates/ferridriver-script/src/bindings/native_modules.rs:29-39`).
- Ambiguous steps always fail; undefined fail under strict (default) with snippets in the error, or pend under `--no-strict`, where Rust and JS paths diverge (`crates/ferridriver-bdd/src/translate.rs:553-578`, `js.rs:740-762`).
- Tag expressions: own parser with not/and/or/parentheses (`crates/ferridriver-bdd/src/filter.rs:27-181`), applied after outline expansion to merged feature, rule, scenario and Examples tags, so individual rows filter. Tag names allow only letters, digits, `_`, `-` (`filter.rs:92`). Sources: `--tags`, `[test].tags`, project `tags`, `FERRIDRIVER_TAGS`. Tags also drive annotations: `@skip`, `@only`, `@fixme`, `@fail`, `@slow`, `@serial` (feature runs on one worker), `@use(k=v)` context options (`translate.rs:44-62`, `:194-308`).
- Mapping to the runner: each feature becomes a `TestSuite`, each expanded scenario a `TestCase`, run by the same `TestRunner::run` (`crates/ferridriver-bdd/src/lib.rs:330-334`, `translate.rs:26-98`, `js.rs:1066-1246`). Test id is file = feature path, suite = `Feature::Rule::Outline`, name = scenario or row title, line = scenario or row line, no column (`translate.rs:334-350`). Steps report as live `TestStep` events with `bdd_keyword`/`bdd_text`/`bdd_line` metadata (`translate.rs:464-537`). Same sharding, workers, retries, fail-fast, reporters and exit codes as `test` (`crates/ferridriver-cli/src/commands/suite.rs:32-100`). Scheduling is per scenario (`runner.rs:1407-1428`).
- `bdd` lacks `test`'s `-g`, `-G`, `--tag`, `--last-failed`, `--list`, `--retries`, `--timeout`, `--max-failures`, `--repeat-each`, `--shuffle`, `--forbid-only` (`crates/ferridriver-cli/src/cli/bdd.rs`). There is therefore no way to list scenarios from the CLI.
- Broken flags: `--dry-run` sets `config.dry_run` (`lib.rs:218-220`) and nothing reads it; only the MCP `run_bdd` tool has a dry run, which lists without matching (`crates/ferridriver-mcp/src/tools/bdd.rs:353-380`). `--language` is stored but `discover_and_parse` passes `None` (`feature.rs:180`, `:220-226`). `--step-timeout` overwrites the whole test timeout (`lib.rs:224-226`). `--order random` only applies to Rust steps (`translate.rs:66-89`).
- Reporters: cucumber-json mirrors playwright-bdd (`crates/ferridriver-test/src/reporter/bdd/cucumber_json.rs:1-202`). messages/ndjson is partial: it emits testRunStarted, testCaseStarted, testStepFinished, testCaseFinished, testRunFinished only, no source, gherkinDocument, pickle, stepDefinition, testCase, hook or attachment messages, and step status is only PASSED or FAILED (`messages.rs:24-80`). usage prints to stdout only.
- Hooks: Rust `#[before|after(all|scenario|step, tags, order)]` (`feature` scope compiles but never dispatches, `crates/ferridriver-bdd/src/hook.rs:20-21`); Rust hooks do not run in the JS-steps path (`js.rs:445-454`). JS hooks run per worker VM; an invalid JS hook tag expression makes the hook apply to every scenario (`js.rs:395`, `:436`).

## 4. Bundling and execution of user code

- One rolldown bundle per suite, not per file: all specs into `ferridriver-tests.js` (`crates/ferridriver-testjs/src/lib.rs:35`, `:417`), all step files into `ferridriver-bdd-steps.js` (`crates/ferridriver-bdd/src/js.rs:246`). Options: platform Neutral (no Node builtin shims), ESM, hidden source map, no code splitting, `mainFields` `["module","main"]` (`ferrijs/crates/ferrijs-bundle/src/bundle.rs:113-143`, `:428-461`). rolldown is pinned at `=1.2.13`.
- Compiled once in the parent before workers spawn, shared by `Arc` (`crates/ferridriver-script/src/bundle.rs:184-200`). Watch and UI re-bundle each cycle.
- Disk bytecode cache persists across runs at `$FERRIDRIVER_CACHE_DIR/ferridriver` or the platform cache, disabled by `FERRIDRIVER_NO_BYTECODE_CACHE` (`crates/ferridriver-script/src/bundle.rs:130-148`). Layout `<base>/bytecode/<abi_tag>/<key>.bin`; the key folds in ABI (QuickJS version, arch, endianness), module name, bundler options, canonical cwd and canonical entry paths; freshness is mtime plus length of every input (`ferrijs/crates/ferrijs-bundle/src/cache.rs:67-221`, `:286-291`, `:425-438`). A cache copied to another machine misses unless absolute paths and mtimes match.
- There is no way to run `test` or `bdd` from a prebuilt bundle: `load_ts_tests` always bundles from files (`crates/ferridriver-testjs/src/lib.rs:411-420`). The split compile path (bundled source in, bytecode out) exists only for `run` and the session host (`crates/ferridriver-script/src/bundle.rs:202-220`, `crates/ferridriver-script/src/session_host.rs:160-170`).
- Module resolution happens in rolldown at bundle time: relative imports, `node_modules`, package.json `exports`/`main`/`module`, conditions, tsconfig per module or a pinned `[test].tsconfig`. At runtime there is no bare-specifier resolution; `require` answers only native or package-provided specifiers (`ferrijs/crates/ferrijs/src/modules/require.rs:1-66`). `@ferridriver/test`, `@playwright/test`, `playwright/test`, `ferridriver`, `@cucumber/cucumber` are native Rust modules kept external and re-linked at load (`crates/ferridriver-script/src/bindings/native_modules.rs:29-39`, `:268-298`).
- Node builtins served: path, buffer, fs, fs/promises, os, util, events, assert, url, process, timers, crypto, zlib, string_decoder, stream, diagnostics_channel, perf_hooks, tty, stream/web (`ferrijs/crates/ferrijs-std/src/modules.rs:380-492`). Absent: child_process, http, https, net, dns, worker_threads, vm, readline. Native `.node` addons are not supported.
- What a remote worker needs on disk: the spec and step sources plus everything they import, and `node_modules` for any imported package (needed to bundle). It also needs the config layers and the files they reference (tsconfig, alias shims, `[secrets].file`, storageState, snapshot dir). Then browsers (`$FERRIDRIVER_BROWSERS_PATH` or the platform cache, Chromium lookup also tries `CHROMIUM_PATH`, Playwright's cache and system Chrome, `crates/ferridriver/src/install.rs:324-345`, `crates/ferridriver/src/state.rs:3065-3160`), `ffmpeg` for video, and whatever the `webServer` command runs (`sh -c`, `crates/ferridriver-test/src/server.rs:319-345`).
- Sandbox: one permission container per realm, narrowing only, kinds read/write/net/env/sys, explicitly not process isolation (`ferrijs/docs/SANDBOX.md:8-171`). `[scripting]` has `allowEnv`, `permissions`, and `allow.commands` (`crates/ferridriver-config/src/lib.rs:519-551`). With no `permissions` table the realm gets `Permissions::all()` except env (`crates/ferridriver-script/src/engine.rs:268-368`); comments claiming "locked down" or "default-deny" are wrong (`crates/ferridriver-testjs/src/lib.rs:37-39`, `crates/ferridriver-config/src/lib.rs:71`). `scriptRoot` is read only by MCP, and the module loader is not jailed (`engine.rs:743`). No child_process; subprocesses only through declared `commands` and sidecars. `process.env` is a frozen allow-listed snapshot (`ferrijs/crates/ferrijs-permissions/src/lib.rs:814-827`). Test VMs get no secrets redactor (`crates/ferridriver-testjs/src/lib.rs:215-227`); reports and traces are redacted.
- Determinism: `Math.random` is seeded per context from the clock by QuickJS and never overridden; `Date` is the real clock (`ferrijs/crates/ferrijs/src/realm.rs:27-56`, clock taming off). Discovery order is sorted, but worker assignment is a shared pull queue, and VM state persists across a worker's tests. Shard assignment depends on cwd. Machine-varying inputs: worker count, platform, browser binary and version, `allowEnv` values.

## 5. Remote browsers, sessions, MCP

### Connecting

- `BrowserType` has `launch`, `connect`, `connect_over_cdp`, `launch_persistent_context`; no `launchServer` (`crates/ferridriver/src/browser_type.rs:175-362`).
- `connect(endpoint, ConnectOptions)` routes by URL: `http(s)://` is a W3C WebDriver server, BiDi by default, Classic for Safari, CDP for Appium UiAutomator2 Chrome (`browser_type.rs:213-248`); `ws://` with Firefox or Safari is direct BiDi (`:250-262`); any other `ws://` is CDP (`:264-271`). WebDriver sessions append `/session` to the endpoint (`crates/ferridriver/src/backend/webdriver/mod.rs:86-98`), so any WebDriver hub (Selenium Grid, Appium) is reachable in principle, with protocol negotiation in `backend/webdriver/negotiation.rs:9-85`.
- `ConnectOptions` has headers, slowMo, timeout, exposeNetwork, capabilities (`crates/ferridriver/src/options.rs:2132-2140`). headers and timeout are honoured; `slowMo` is dropped on connect (`browser_type.rs:297-305`) and `exposeNetwork` is never read.
- No Playwright server protocol: `chromium().connect("ws://<playwright run-server>")` would be treated as CDP; Android states `NO_PLAYWRIGHT_SERVER` (`crates/ferridriver/src/android/api.rs:118-154`).
- Config: browser instances in `[browser]`, `[test.browser]`, `[mcp.browser]` with `connectUrl`, `connectOptions`, `discoverProfile`, `discoverCommand` (`crates/ferridriver-config/src/browser.rs:158-167`, `:320-345`). Any `connectOptions` forces `ConnectMode::WebDriver` even for a `ws://` URL (`browser.rs:587-626`), which then fails on non-http URLs, so headers for a CDP websocket cannot be set from config. Without `connectOptions`, a URL becomes plain `ConnectUrl` (`browser.rs:627`).
- `ferridriver test`/`bdd` can target an already-running browser only through config, `[test.browser] instance = "..."` resolved at `crates/ferridriver-test/src/runner.rs:1488-1497`. The CLI `--connect` is ignored (section 1). When connected, each worker opens its own connection to the same browser (`runner.rs:1545-1549`) and each test gets a new isolated context; a connected browser is not closed on teardown (`crates/ferridriver/src/backend/cdp/mod.rs:1222-1245`). `[test.browser].slowMo` is merged but never applied (`runner.rs:2780-2843`).

### Browser server mode

- No `launchServer`, no `browser.wsEndpoint()`, no CDP proxy for remote clients.
- `browser.bind(title, {host, port, token})` publishes a ferridriver session, not a CDP endpoint (`crates/ferridriver-session/src/bind.rs:108-264`, `crates/ferridriver-script/src/bindings/browser.rs:335-369`); the Node binding refuses it (`crates/ferridriver-node/src/browser.rs:481-485`).

### Named sessions

- `ferridriver session open|list|close|close-all|attach` (`crates/ferridriver-cli/src/cli/session.rs:16-50`). `open` spawns a detached host that honours `--connect`, `--auto-connect`, `--instance` (`crates/ferridriver-cli/src/commands/session.rs:89-329`).
- Registry: one JSON descriptor per session at `<cache_dir>/ferridriver/sessions/<id>.json` (`FERRIDRIVER_SESSION_DIR` overrides), owner-only dir with a lock file, fields id, endpoint (with token), generation, pid, browser, version, workspace dir, metadata (`crates/ferridriver-session/src/registry.rs:24-139`, `:321-326`). Default transport is a Unix socket; TCP on request.
- Wire: UTF-8 JSON plus a NUL terminator, 64 MiB max (`crates/ferridriver-session/src/transport.rs:14-80`). Client `Command{id, verb, context?, args}`; server sends any number of event frames then one response (`crates/ferridriver-session/src/protocol.rs:27-44`, `:278-404`).
- Verbs: `run` (client-bundled ES module source plus source map, never bytecode; streams `console`, and `action`/`code`/`page` when asked), `session.auth`, `session.close` (needs endpoint and generation), `input` (mouse move/down/up/wheel, key down/up, insert text), `screencast` (JPEG frames until hang-up), `recorder.start|stop|mode|assert` (`protocol.rs:66-379`, `crates/ferridriver-session/src/drive.rs:51-375`).
- Auth: TCP endpoints are written `ws://host:port/?token=...` but the transport is raw TCP, not WebSocket, and has no TLS (`crates/ferridriver-session/src/server.rs:174-182`). Loopback without a token has no auth; off-loopback requires a token (generated if absent), compared by SHA-256 digest, and the first frame must be `session.auth` (`server.rs:86-114`, `:364-368`). The CLI reads `FERRIDRIVER_SESSION_TOKEN` from the environment.
- Remote clients: `SessionClient::connect(endpoint)` works from Rust (`crates/ferridriver-session/src/client.rs:42-63`), but every CLI client resolves sessions only through the local registry and enforces version equality (`client.rs:78-98`); no CLI flag accepts a raw endpoint.
- Concurrency: one task per connection, in-order replies per connection, concurrent runs across connections, runs serialized per context (`server.rs:263-483`, `crates/ferridriver-session/src/lifecycle.rs:95`).

### MCP server

- 13 tools (`crates/ferridriver-mcp/src/tools/mod.rs:39-48`): connect, navigate, page, snapshot, screenshot, evaluate, search_page, diagnostics, run_script, run_bdd, ferridriver_extensions, webmcp_tools, webmcp_call. All except extensions take an optional `session` key `instance:context` (`crates/ferridriver-mcp/src/params.rs:8-19`). Docs still say ten.
- Transports: stdio, and rmcp Streamable HTTP at `/mcp` (`crates/ferridriver-mcp/src/mcp.rs:159-191`). HTTP binds `0.0.0.0` with no auth (`mcp.rs:183`) and shares one server and browser state across all HTTP clients, separated only by the `session` key.
- `--connect` and `--auto-connect` work here (`crates/ferridriver-cli/src/cli/browser.rs:154-165`); the `connect` tool attaches at runtime.
- Codegen: local `codegen` always launches its own headed Chromium and ignores the browser flags; `codegen --attach <session>` records over the session protocol (`crates/ferridriver-cli/src/commands/codegen.rs:78-235`).

## 6. Networking hooks for tunnels

- Proxy type `ProxyConfig {server, bypass, username, password}` (`crates/ferridriver/src/options.rs:2744-2750`), at launch and per context.
- Launch proxy: Chromium `--proxy-server`/`--proxy-bypass-list`, WebKit `--proxy` (`options.rs:2762-2787`), BiDi `session.new` proxy capability (`crates/ferridriver/src/state.rs:1544-1553`).
- Per-context proxy: CDP `Target.createBrowserContext {proxyServer, proxyBypassList}` (`crates/ferridriver/src/backend/cdp/mod.rs:1006-1018`), WebKit `Playwright.createContext` (`backend/webkit/browser.rs:340-345`), BiDi `browser.createUserContext({proxy})` (`backend/bidi/browser.rs:405-412`); unsupported on WebDriver Classic.
- Proxy credentials are never used on any backend: only the struct declares them (`options.rs:2748-2749`). CDP answers `Fetch.authRequired` from `httpCredentials` only and cancels otherwise (`backend/cdp/mod.rs:7184-7221`). The config crate rejects instance proxy credentials (`crates/ferridriver-config/src/browser.rs:716-723`).
- SOCKS: BiDi maps `socks5://`/`socks4://` (`backend/bidi/browser.rs:620-649`); CDP and WebKit pass the server string through, so Chrome's own SOCKS5 applies; no SOCKS auth anywhere.
- Test runner: `use.proxy` is applied only as launch flags with server and bypass (`crates/ferridriver-test/src/runner.rs:2796-2802`); never as a per-context proxy, credentials dropped, and `test.use({proxy})` is not a recognised key (`crates/ferridriver-test/src/worker.rs:430-555`).
- Host resolver rules: no public API. `--host-resolver-rules` is used only for managed Android (`crates/ferridriver/src/android.rs:152-171`). On desktop Chromium it works as a raw arg through `[test.browser] args` or instance `args`/`argsCommand` (`crates/ferridriver-config/src/test.rs:692`, `browser.rs:140-149`), applied unfiltered (`state.rs:2847-2851`). Not available on Firefox or WebKit.
- Route interception: page and context `route`, `routeFromHAR`, `routeWebSocket`, `unroute` (`crates/ferridriver/src/page.rs:3872-4228`, `context.rs:2106-2227`); `continue({url})` rewrites via CDP `Fetch.continueRequest` and WebKit `Network.interceptWithRequest`, but BiDi re-issues the request with a fresh default reqwest client (`backend/bidi/page.rs:4516-4632`), bypassing the browser proxy. `route.fetch` goes through the Rust HTTP client (`crates/ferridriver/src/route.rs:200-291`). WebSocket routing is page-side, so the upstream socket uses the browser's proxy.
- APIRequestContext: reqwest with rustls; `HttpClientOptions` has no proxy field (`crates/ferridriver/src/http_client.rs:37-58`). `request.newContext({proxy})` is rejected in Node and script (`crates/ferridriver-node/src/http_client.rs:342-345`, `crates/ferridriver-script/src/bindings/http_client.rs:280-281`), as is `clientCertificates`. `context.request`/`page.request` share cookies with the context but send through reqwest, so the context proxy does not apply (`http_client.rs:750-770`). The ferrijs engine never calls `.no_proxy()` (`ferrijs/crates/ferrijs-fetch/src/engine.rs:213-235`), so reqwest's default `HTTP(S)_PROXY`/`NO_PROXY` handling should apply; untested. The runner's `request` fixture sets only `base_url` and `http_credentials` (`crates/ferridriver-test/src/worker.rs:842-866`).
- Other context options: `ignoreHTTPSErrors`, `extraHTTPHeaders`, `httpCredentials`, `offline` implemented on CDP, WebKit, BiDi. Client certificates absent from core.

## 7. Performance

- `BENCHMARKING.md` defines runner throughput (`crates/ferridriver-test/tests/bench_runner.rs`), per-operation latency against Playwright (`crates/ferridriver-node/test/benchmark.ts`), and whole-suite A/B (`scripts/bench-vs-playwright.sh`).
- Whole suite, M5 Max, 4 workers (`BENCHMARKING.md:195-212`): no-fixture workload 23 ms vs Playwright 634 ms; `{page}` with empty bodies 906 ms vs 1523 ms; 96 DOM tests 1411 ms vs 2259 ms, peak RSS about 1.1 GB vs 2.6 GB.
- Startup-dominated 2-test run on M3 Pro: 184 ms vs 988 ms; process startup 61 ms vs 975 ms; context plus page per test 15.1 ms vs 16.2 ms (`BENCHMARKING.md:220-243`). A context plus first page costs about 42 ms, mostly renderer spawn (`:303-312`).
- Per-op on Linux cdp-pipe vs Playwright 1.60: sum of medians 86.9 ms vs 107.5 ms (`BENCHMARKING.md:132-152`).
- Reuse: one browser per worker for the whole run, fresh context per test, optional context prewarm (default 0; the doc contradicts itself at `BENCHMARKING.md:377` vs `:505`), no page reuse, one VM per worker, bytecode compiled once per run and cached on disk across runs.
- Startup path: mimalloc, stale browser sweep, config fold, extension load, discover, bundle (cache hit possible), collection VM, plan translate, webServer start, launch plan, spawn workers, lazy browser launch on first fixture (`crates/ferridriver-cli/src/main.rs:11-89`, `crates/ferridriver-testjs/src/lib.rs:411-518`, `runner.rs:1267-1565`).
- `crates/ferridriver-gate` is the repository's own CI job scheduler (jobs with a browser budget), not a product feature.

## 8. Gaps for a grid, with proposed ferridriver changes

### (a) Enumerating work units

- Gap: `--list` is text with no ids, lines, projects or tags; `bdd` has no list at all and its `--dry-run` is a no-op; listing in multi-project runs starts web servers.
- Change: `ferridriver test --list --format json` and `ferridriver bdd --list --format json` emitting one record per test: `stableId`, `project`, `file`, `line`, `column`, `titlePath`, `tags`, `annotations`, `retries`, `timeout`, and a `groupKey` naming the serial group or `@serial` feature that must stay together. Never start web servers or launch browsers when listing. Make `bdd --dry-run` match steps without a browser and report undefined and ambiguous steps.

### (b) Running an assigned subset deterministically

- Gap: no filter by stable id or `file:line`; shard keys depend on cwd and split serial groups; hash sharding cannot balance by duration; retries drop per-test settings; `fullyParallel`, `globalSetup`, `--only-changed` and project `testMatch` are inert; `--connect` is ignored.
- Change: `--test-id <id>` (repeatable) and `--test-list <file>` selecting by `stableId`, plus `file:line` positional arguments. Compute the file part of ids relative to the config root, not the cwd. Shard by `groupKey` so serial groups stay whole, and accept an explicit assignment file so the grid can balance by historical duration. Fix `retry_shared` to carry timeout, retries, expected status, annotations, `use` options and the serial group. Seed `Math.random` from the shuffle seed when one is given.

### (c) Streaming results live

- Gap: no reporter writes machine-readable events as they happen; blob and json write at `finalize`; attachments only arrive with `TestFinished`.
- Change: a `stream` reporter that writes the blob `WireEvent` lines (schema 4) to stdout, a file descriptor, a file or a socket, flushing each line, with attachments written to `outputDir` and referenced by path (or a separate `attachment` event). The runner worker in ferricheck can tail this and forward it, and the same lines concatenated are already a valid blob body.

### (d) Merging results from many workers

- Gap: blob and `merge-reports` exist, but `--shard` does not populate the blob header, every shard writes `report.zip`, JS reporters are unavailable in merge, step `subtitle`/`params` are dropped, and duplicate attempts of one test from different blobs (a grid re-running a test on another worker) are not reconciled.
- Change: inject shard index and total from `--shard` and default the file name to `report-<index>.zip`; install JS reporters in `merge-reports`; keep step subtitle and params; merge by `stableId`, folding attempts from different blobs into one test with ordered attempts and recomputing flaky status.

### (e) Running against grid-provided browsers

- Gap: `test`/`bdd` ignore `--connect`. Config `connectOptions` forces WebDriver mode, so a CDP websocket with auth headers cannot be configured. `slowMo` and `exposeNetwork` are dropped; there is no browser server mode exposing CDP or a Playwright-compatible endpoint; MCP HTTP binds all interfaces with no auth and shares one browser state across clients; session TCP has no TLS and the CLI cannot take a raw endpoint.
- Change: wire `--connect`/`--auto-connect` through `apply_shared`; let `connectOptions` apply headers to `ws://` CDP and BiDi URLs instead of forcing WebDriver; honour `slowMo`. Add `ferridriver browser serve` (and `BrowserType::launch_server`) that launches a browser and exposes an authenticated CDP websocket, so grid nodes can hand endpoints to test workers. For agents, add bearer-token auth, a bind address option and per-client browser isolation to MCP HTTP, and a `--endpoint` flag on `run`, `session attach` and `codegen --attach`, with TLS or WebSocket framing on the session transport.

### (f) Routing traffic through a tunnel

- Gap: proxy credentials are never sent; the runner applies `use.proxy` only as a launch flag, never per context, and not from `test.use`; `request.newContext({proxy})` is rejected; `context.request`, `route.fetch` and BiDi `continue({url})` bypass the browser's proxy; host mapping is a raw Chromium-only flag.
- Change: answer proxy `407`s from `ProxyConfig` credentials on every backend (CDP `Fetch.authRequired` with source `Proxy`, BiDi `network.authRequired`, WebKit); apply `use.proxy` as a per-context proxy and accept it in `test.use`; add a proxy option to `HttpClientOptions` and make context-bound clients and `route.fetch` inherit the context proxy; build the BiDi rewrite client from the context's settings. The tunnel design should then be proxy-based (the tunnel agent exposes HTTP CONNECT or SOCKS5), since a proxy covers browser and API traffic on every backend once these land, while resolver rules cover Chromium page traffic only.

### Also relevant to the grid

- Shipping a suite: every worker must re-bundle from source and needs `node_modules`. A `ferridriver bundle` command producing a portable artifact (bundled source, source map, test manifest) plus `test --from-bundle` would let the grid bundle once in CI and ship one file; the session host's split compile path is the precedent.
- Isolation: test realms get full read, write, net and sys unless `[scripting].permissions` is set, and SANDBOX.md disclaims process isolation. Multi-tenant workers need container or VM isolation regardless.
- Exit codes do not distinguish interrupted, timed-out or infrastructure failures from test failures; a grid needs that distinction to decide whether to retry a shard elsewhere.
