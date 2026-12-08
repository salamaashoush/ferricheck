# What ferricheck can ask of ferridriver

Every ferridriver capability a browser check or a suite can use, where each
is set in ferricheck, and the test that proves it takes effect through
ferricheck rather than only in ferridriver. A row's test creates the check
the way a user would (the API, a deploy or an agent's MCP call), runs it on
a real runner with ferridriver, and reads the result: the page reports what
it saw, the run keeps what it should, or the site saw the request.

Each surface takes the same shape, so one name works everywhere:

- **API field**: the path in `CheckInput`
  (`POST /api/v1/orgs/{org}/projects/{project}/checks`).
- **Deploy key**: the same path under `[[check]]` in `ferricheck.toml`, such
  as `[check.config.context] locale = "de-DE"`; the file's top-level
  `project` names the project its checks go to.
- **MCP**: the same path in the `check` argument of `create_check` and
  `update_check`, whose schema is the API's `CheckInput`, beside the
  `project` every project tool takes.
- **Suite**: a suite run is ferridriver's own suite, so it takes the key in
  its `ferridriver.toml` as written, usually in `[test.use]`.

The API validates every option; the check form sends what it holds and puts
the API's field errors on its fields, so the two can never disagree.

Tests named here live in `crates/ferricheck-server/tests/`: `conformance.rs`
for the context options, `capture.rs` for what runs keep, `e2e.rs` for the
older end-to-end tests, and `api.rs`, `execution.rs`, `governance.rs` for
what needs no browser. The check form's options and the video player are
covered by `web/e2e/browser-options.test.ts` and `web/e2e/video.test.ts`.

## Scripts

| Capability | Check form | API field | Suite | Test |
|---|---|---|---|---|
| A plain script, the journey alone | Script, Plain script | `config.style: script` | `[test] scriptMatch` | `e2e.rs` `plain_scripts_run_as_checks_with_the_check_api`, `web/e2e/plain-scripts.test.ts` |
| A test file, each test a result | Script, Test file | `config.style: test` (or absent) | `[test] testMatch` | `e2e.rs` `browser_checks_run_through_ferridriver` |
| A plain script in a sandbox | as above | as above | none | `e2e.rs` `plain_scripts_run_in_a_sandbox` |
| Numbers and notes on the run | the script: `check.metric()`, `check.note()` | none | the extension's annotations | `e2e.rs` `plain_scripts_run_as_checks_with_the_check_api` |
| Headers for some hosts only | the script: `check.setHeaders(headers, { hosts })` | none | none | same test |
| A run fails on a metric outside its budget | Script, Metric budgets | `config.metricBudgets` | none | same test; `browser.rs` `a_metric_outside_its_budget_or_missing_fails_the_run` |
| A metric's history | none yet | `GET .../checks/{id}/metrics` | none | same test |
| A runner older than the current protocol is refused every job | none | `426` from `/runner/v1/*` | none | `execution.rs` `runners_below_the_current_protocol_are_refused` |
| Completion of the check API and a plain script's globals | the editor | `GET /api/v1/editor/types` | none | `api.rs` `the_editor_knows_the_globals_of_each_script_style`, `web/e2e/plain-scripts.test.ts` |

New checks, recordings and the agent's checks are plain scripts; a check saved with
no `style` is a test file. `web/src/docs/content/monitor/browser-checks.md` has the reasons, the check
API and how it compares with Catchpoint's.

## Browsers and emulation

| Capability | Check form | API field | Suite | Browsers | Test |
|---|---|---|---|---|---|
| Browser | Browsers | `config.browser` | `[test.browser] browser` | all | `e2e.rs` `browser_checks_run_through_ferridriver` |
| Several browsers, a result each | Browsers (choose several) | `config.browsers` | `[[test.projects]]` | all | `conformance.rs` `one_check_runs_on_every_browser_it_names` |
| Device | Device | `config.context.device` | `use.device` | all | `conformance.rs` `every_context_option_reaches_the_page`, row "device" |
| Viewport | Emulation, Viewport | `config.context.viewport` | `use.viewport` | all | same test, row "viewport" |
| Colour scheme | Emulation, Colour scheme | `config.context.colorScheme` | `use.colorScheme` | Chromium, WebKit | same test, rows "colour scheme dark" and "light" |
| Reduced motion | Emulation, Motion | `config.context.reducedMotion` | `use.reducedMotion` | Chromium, WebKit | same test, row "reduced motion" |
| Locale | Emulation, Locale | `config.context.locale` | `use.locale` | all | same test, row "locale" |
| Time zone | Emulation, Time zone | `config.context.timezone` | `use.timezoneId` | all | same test, row "time zone" |
| Geolocation | Emulation, Geolocation | `config.context.geolocation` | `use.geolocation` | all | same test, row "geolocation" |
| Permissions | Permissions, Grant without asking | `config.context.permissions` | `use.permissions` | Chromium, WebKit (six of them) | same test, row "permissions" |
| User agent | Emulation, User agent | `config.context.userAgent` | `use.userAgent` | all | same test, row "user agent" |

The form and the API refuse a combination ferridriver cannot emulate on a
chosen browser, naming the field: a colour scheme or reduced motion with
Firefox (its WebDriver BiDi has no command for either), throttling with
anything but Chromium, ignoring HTTPS errors on WebKit (ferridriver drops
the option there), and on WebKit any permission but geolocation,
notifications, camera, microphone, clipboard-read and screen-wake-lock.

## Network

| Capability | Check form | API field | Suite | Browsers | Test |
|---|---|---|---|---|---|
| Offline | Network, Pretend to be offline | `config.context.offline` | `use.offline` | all | `conformance.rs` `every_context_option_reaches_the_page`, row "offline" |
| Network throttling | Network, Throttling | `config.context.network` | `use.networkConditions` | Chromium | `e2e.rs` `browser_checks_run_on_a_throttled_network` |
| CPU throttling | Network, CPU | `config.context.cpuSlowdown` | `use.cpuThrottling` | Chromium | `conformance.rs` `a_slower_cpu_slows_the_page` |
| Extra headers | Network, Extra headers | `config.context.extraHeaders` | `use.extraHTTPHeaders` | all | `conformance.rs` row "extra headers" |
| HTTP credentials | Network, HTTP authentication | `config.context.httpCredentials` | `use.httpCredentials` | all | `conformance.rs` row "HTTP credentials" |
| Ignore HTTPS errors | Network, Ignore HTTPS errors | `config.context.ignoreHttpsErrors` | `use.ignoreHTTPSErrors` | Chromium, Firefox | `conformance.rs` row "ignore HTTPS errors" |
| Proxy | Network, Proxy | `config.context.proxy` | `use.proxy` | all | `conformance.rs` row "proxy" |
| Base URL | Starting state, Base URL | `config.context.baseUrl` | `use.baseURL` | all | `conformance.rs` row "base URL" |
| Trace context to chosen hosts | Network, Trace hosts | `config.traceHosts` | an extension of the suite's own | all | `e2e.rs` `browser_checks_carry_the_trace_to_their_trace_hosts` |

A check's proxy applies only where the runner starts the browser itself. A
check on a tunnel is refused at save, and a runner whose browser traffic
already goes through its own proxy (a sandbox, or `--egress-proxy`) runs
the check as an error that says so, since a browser has one proxy and the
runner's is the only way out of a sandbox. Header values, credentials, the
user agent and the proxy may name secrets as `{{NAME}}`.

## Starting state

| Capability | Check form | API field | Suite | Browsers | Test |
|---|---|---|---|---|---|
| A signed-in storage state | Starting state, Start signed in with | `config.context.storageState` | `use.storageState` (a file in the suite) | all | `conformance.rs` `project_files_start_the_page_and_runs_keep_their_traffic` |
| Replay responses from a HAR archive | Starting state, Replay recorded responses | `config.context.har` | `context.routeFromHAR()` in the spec | all | same test |
| Record a run's traffic as a HAR archive | Evidence, Keep a HAR archive | `config.capture.har` | `routeFromHAR(path, { update: true })` | all | same test |

Storage states and HAR archives are project files: Variables, Files in the
project, or `POST /api/v1/orgs/{org}/projects/{project}/browser-files`
with the file's content. They are sealed under `FERRICHECK_SECRET_KEY` like secrets, shown
only by what they hold (cookies, origins, hosts, responses), and opened into
the job of a check that names them and nothing else; every cookie and local
storage value of a storage state is redacted from the run as
`<secret>STORAGE_STATE</secret>`. A check naming a file its project lacks is
refused at save, and a file a check names cannot be deleted. Adding,
replacing and deleting files is the work of the project's admins
(`values.edit` in the project's `can`), as for its values. Deploys and
MCP calls name files and the MCP tool `list_browser_files` lists them by
name and what they hold; neither creates one, so an agent never handles a
signed-in state. Tested by `api.rs`
`browser_files_are_sealed_summarized_and_held_by_their_checks` and
`conformance.rs` `deploys_and_agents_set_the_same_options`. Moving a check
to another project (`POST .../checks/move`, the MCP tool `move_checks`)
refuses one naming a file the target lacks, since the file is the
project's and never moves with it: `projects.rs`
`checks_move_with_their_history_or_are_refused_with_why`.

## What a run keeps

| Capability | Check form | API field | Suite | Test |
|---|---|---|---|---|
| Trace policy | Evidence, Keep the trace | `config.capture.trace` | `trace` | `e2e.rs` `browser_checks_run_through_ferridriver` |
| Video policy | Evidence, Keep a video | `config.capture.video` | `video` | `capture.rs` `videos_and_screenshots_follow_each_policy` |
| Screenshot policy | Evidence, Keep a screenshot | `config.capture.screenshot` | `screenshot` | same test |
| Retries, a video per attempt | Schedule, Retries | `retries`, `retryDelaySeconds`, `retryBackoff`, `retryElsewhere` | `retries` | `capture.rs` `retries_keep_a_video_for_each_attempt`, `e2e.rs` `browser_checks_record_each_test_and_its_attempts` |
| A suite's videos | none | none | `[test.video] mode` | `capture.rs` `suite_units_keep_the_videos_their_config_records` |
| Video retention | Organization settings, Data | `PUT .../data-controls` `videoRetentionDays` | the organization's | `governance.rs` `videos_are_kept_for_their_own_retention_then_deleted` |
| Video size limit | none (the plan's) | `maxVideoMb` in the plan | the plan's | `execution.rs` `videos_past_the_plans_limit_are_refused_and_say_why` |

Each policy is `always`, `on_failure`, `on_retry` (attempts after the first)
or `never`. A check's retries are the control plane's, so each attempt is a
run of its own with its own video, named on that attempt's test result. A
video is kept for the plan's video retention (never longer than its
artifacts), or the organization's shorter one, and is refused past the
plan's size; the run says which file was not kept and why.

## Audits, AI checks, and comparisons

| Capability | Check form / CLI | API field | Suite | Test |
|---|---|---|---|---|
| One-time codes (TOTP) | the script: `totp(process.env.NAME)` | a secret | `totp()` in the spec | `conformance.rs` `a_sign_in_behind_an_authenticator_app_passes` |
| Accessibility audit | Accessibility check | `kind: accessibility` | `page.checkAccessibility()` | `e2e.rs` `accessibility_checks_judge_axe_violations` |
| Performance audit | Performance check | `kind: performance` | none | `e2e.rs` `performance_checks_measure_web_vitals` |
| Unified Lighthouse & security-header audit (`ferridriver audit`) | Audit check | `kind: audit` | none | `ferricheck-runner` `exec::audit` `summarizes_unified_report_redacts_secrets_and_judges_budgets` |
| V8 heap memory-leak check | Heap check | `kind: heap` | none | `ferricheck-runner` `exec::heap` `summarizes_redacts_secrets_and_judges_leaks` |
| Streamable-HTTP MCP server check (OAuth discovery, schema drift, `tools/call`) | MCP check | `kind: mcp` | none | `ferricheck-runner` `exec::mcp` `json_mcp_handshake_oauth_schema_hash_and_tool_calls_pass`, `snapshot_baseline_reports_structured_schema_diff_on_drift` |
| Streaming LLM endpoint check (TTFT, stall detection, JSON Schema, tokens/sec) | LLM check | `kind: llm` | none | `ferricheck-runner` `exec::llm` `openai_stream_measures_ttft_validates_schema_and_redacts_secrets`, `detects_mid_stream_stall_and_aborts` |
| WebMCP site contract check (`--enable-features=WebMCP`) | WebMCP check | `kind: webmcp` | none | `ferricheck-runner` `exec::webmcp` `summarizes_passing_contract_and_redacts_secrets`, `detects_flipped_annotations_missing_tools_schema_drift_and_call_failure` |
| Visual comparisons | Visual comparisons | `config.visual` | `expect.toHaveScreenshot` | `e2e.rs` `browser_checks_compare_screenshots_with_masks_and_their_policy`, `suite_screenshots_are_recorded_compared_and_approved` |
| Visual draw-to-mask ignore regions | Visual diff inspector | `GET\|PUT .../visual/masks` | applied to managed visual comparisons | `ferricheck-server` `api::visual` `save_masks_validates_key_and_regions`, `web/test/visual-inspect.test.ts` |
| Interactive check/test recording (`ferridriver codegen`) | `ferricheck record <url> [--format test\|bdd\|rust]` | none (local CLI) | generates TS, Gherkin BDD, or Rust specs | `crates/ferricheck/src/record.rs` `defaults_map_to_ts_test_on_chromium`, `bdd_format_uses_gherkin_language_without_ts_target` |
| Playwright suite migration | `ferricheck migrate playwright [--write] [--ci github\|gitlab]` | none (local CLI) | generates `ferridriver.toml` + CI workflow | `crates/ferricheck/src/migrate.rs` `scans_directory_flags_playwright_only_patterns_and_renders_ci`, `write_flag_persists_ferridriver_toml` |

## Browser sessions

A session is a browser on a runner for someone elsewhere to drive, so the
capabilities are ferridriver's own endpoints rather than check options.
The surface is `POST /api/v1/orgs/{org}/projects/{project}/sessions`, the
New session dialog, `ferricheck session open` and the MCP tool
`create_session`, which all take the same fields.

| Capability | New session | API field | Test |
|---|---|---|---|
| A DevTools endpoint for Playwright, Puppeteer or `ferridriver test --connect` | Connect with, CDP | `kind: cdp` | `e2e.rs` `sessions_relay_cdp_and_mcp_across_replicas`, `web/e2e/sessions.test.ts` |
| ferridriver's MCP server for an agent | Connect with, MCP | `kind: mcp` | same test |
| The recorder writing a browser check | Connect with, Recording | `recorder: true` | `e2e.rs` `recordings_relay_a_browser_across_replicas_and_become_checks`, `web/e2e/recorder.test.ts` |
| Start signed in from a storage state | Start signed in | `browserFile` | `e2e.rs` `sessions_start_from_and_save_signed_in_state` |
| Save the browser's sign-in as a storage state | Save sign-in as browser file | `POST .../sessions/{id}/state` | same test |
| A replay: frames, pages, console, network | on by default | `record` | `e2e.rs` `a_session_leaves_a_replay_of_what_it_showed_and_logged` |
| Viewport | none (the API) | `viewport` | `e2e.rs` `recordings_relay_a_browser_across_replicas_and_become_checks` |
| Through a tunnel | Tunnel | `tunnelId` | `e2e.rs` `sessions_reach_private_hosts_through_their_tunnel` |
| In a sandbox | the location's runners | none | `e2e.rs` `sessions_run_in_a_sandbox` |
| The agent's browser, watched, taken over and handed back | Agent, Write a check with AI; `ferricheck agent write`; `start_agent_run` | `POST .../agent-runs` (`kind: author\|incident\|task`), `.../agent-runs/{id}/take-over\|hand-back` | `agent.rs` `the_author_agent_writes_a_check_in_a_live_browser`, `api.rs` `an_agent_run_opens_its_browser_and_answers_to_people`, `web/e2e/agent.test.ts` |
| Autonomous goal-driven browser task agent (`Kind::Task`) | Agent, Run a task; `start_agent_run` (`kind: task`) | `POST .../agent-runs` (`kind: task`) | `crates/ferricheck-server/src/agent/mod.rs` |
| In-band MCP session tools (drive, inspect, extract without separate CDP/MCP sockets) | `/mcp` tools `session_snapshot`, `session_run_script`, `session_run_bdd`, `session_screenshot`, `session_search_page`, `session_extract`, `session_diagnostics`, `session_webmcp_tools`, `session_webmcp_call` | `POST /mcp` | `crates/ferricheck-server/src/mcp/tools.rs` |
| Multi-provider BYOK AI (Anthropic, OpenAI-compatible/Ollama/vLLM, Amazon Bedrock) | Organization settings, AI provider | `GET\|PUT\|DELETE .../ai-provider`, `POST .../ai-provider/test` | `ai_provider.rs` |

Sessions run Chromium only.

## Suites from CI

What `ferricheck run` and a suite's pages do beyond running ferridriver's
own suite. The design is `design/suites.md`.

| Capability | Where | API | Test |
|---|---|---|---|
| A suite made by its first run, under its source | Suites | `suite` on a run, `GET .../suites` | `suites.rs` `a_source_makes_its_suite_and_later_runs_join_it` |
| Health on the default branch: pass rate, failing streak, flaky and muted tests | Suite page | `GET .../suites/{id}` | `suites.rs` `a_run_is_compared_with_the_last_settled_run_of_the_default_branch`, `web/e2e/suites.test.ts` |
| New failures against the default branch | Run, Tests | `baseline` on a run, `onBaseline` on its tests | same test; `ferricheck run --pr-comment` |
| Flaky tests across runs | Suite, Tests; the MCP tool `list_suite_tests` | `GET .../suites/{id}/tests?view=flaky` | `suites.rs` `flakiness_reads_across_the_default_branch` |
| Matrix legs as runs of their own | none: legs that differ in browser, labels or files | `fingerprint` on a run | `suites.rs` `legs_of_one_build_are_runs_of_their_own` |
| A re-attempt reruns only what failed | `ferricheck run` on a re-attempt; `--rerun-all` | `onlyFailed` without `rerunOf` | `suites.rs` `a_re_attempt_reruns_only_what_had_no_final_pass`, `crates/ferricheck/tests/run.rs` |
| Rerun failed, or every test | Run, Rerun failed | `rerunOf`, `onlyFailed` | `web/e2e/suites.test.ts` |
| Failed tests first | none | `prioritized` on a run | `suites.rs` `tests_that_failed_last_time_go_first` |
| A muted test fails nothing | Suite, Tests, Mute test; the test's page; the MCP tools `mute_test`, `unmute_test` | `POST\|DELETE .../tests/{id}/mute` | `suites.rs` `a_muted_failure_fails_nothing`, `web/e2e/suites.test.ts` |
| Told when the default branch fails and recovers | Suite, Settings, Notifications | `notify` on a suite | `suites.rs` `a_suite_tells_its_channels_when_the_default_branch_fails_and_recovers` |
| Commit status, GitHub Check Runs, and pull request comment | `ferricheck run --github-status --pr-comment` | GitHub Check Runs & Issues API, with `GITHUB_TOKEN` | `crates/ferricheck/tests/run.rs` `suites_run_on_the_grid_through_the_cli` |
| GitLab commit status and merge request note | `ferricheck run --gitlab-status --mr-comment` | GitLab Commit Statuses & MR Notes API | `crates/ferricheck/src/gitlab.rs` |
| Suite report exports (`junit`, `json`, `markdown`, `html`, `ctrf`, `sarif`) | Run, Export; `ferricheck run --reporter` | `GET .../suite-runs/{id}/report?format=` | `ferricheck-server` `api::suites::runs` `ctrf_export_produces_valid_common_test_report_format`, `sarif_export_produces_valid_v210_code_scanning_report`, `html_export_renders_kpis_filters_run_link_and_escapes_xss` |
| Recurring failure clusters with triage categories & linked issues | Suite, Failure clusters | `GET .../suites/{id}/clusters` | `ferricheck-server` `api::suites::tests` `suite_clusters` |
| CI cancelling the job cancels the run | SIGTERM to `ferricheck run` | `POST .../suite-runs/{id}/cancel` with `ci` | same test |
| A job file for the project | Suites, Set up CI | none | `web/e2e/suites.test.ts` |

## Where it runs

| Capability | Where it is set | API | Test |
|---|---|---|---|
| A runner per process, joined with a location key | Location, Keys; `FERRICHECK_LOCATION_KEY` on the runner | `POST .../locations/{id}/keys`, then `POST /runner/v1/register` | `e2e.rs` `every_runner_process_with_a_key_is_a_runner_of_its_own`, `locations.rs` `every_process_with_a_key_registers_as_a_runner_of_its_own`, `web/e2e/locations.test.ts` |
| Labels every runner of a key carries | Keys, Create key, Labels | `labels` on the key | `locations.rs` `every_process_with_a_key_registers_as_a_runner_of_its_own` |
| A runner that finishes its jobs and stops | Runner menu, Drain and stop | `POST .../runners/{id}/drain` | `e2e.rs` `a_drained_runner_finishes_its_job_and_stops` |
| A runner added by hand before keys | none (the API, deprecated) | `POST .../locations/{id}/runners` | `e2e.rs` `every_runner_process_with_a_key_is_a_runner_of_its_own` |
| A check only runners with labels take | Check form, Schedule, Runner labels; `runnerLabels` in a deploy file; the MCP tools `create_check`, `update_check` (`runner_labels`) and `get_check` | `runnerLabels` on the check | `e2e.rs` `a_check_requiring_a_label_runs_only_on_the_runner_carrying_it`, `locations.rs` `checks_require_runner_labels_and_their_jobs_carry_them`, `api.rs` `agents_reach_checks_over_mcp`, `web/e2e/locations.test.ts` |
| At most N jobs at once at a location | Location, Settings, Concurrency | `maxRunning` on the location | `locations.rs` `the_cap_holds_exactly_with_serial_claims`, `the_cap_holds_within_one_batch_under_concurrent_claims`, `web/e2e/locations.test.ts` |
| Refusing runners older than a version | `FERRICHECK_MIN_RUNNER_VERSION` on the control plane | `426` on register and claim; `versionStatus` on a runner | `locations.rs` `runners_older_than_the_minimum_are_refused_with_426`, `e2e.rs` `a_runner_older_than_the_minimum_stops_instead_of_retrying` |
| A private location kept to chosen projects | Location, Settings, Projects; project settings, Locations; `ferricheck locations projects`; the MCP tool `list_locations` (`grant`, `project`) | `GET\|PUT .../locations/{id}/grant`, `GET .../projects/{project}/locations` | `grants.rs` `a_project_a_location_does_not_run_is_refused_it_wherever_work_picks_one`, `a_runner_at_a_limited_location_is_never_handed_another_projects_work`, `narrowing_a_grant_is_refused_while_checks_of_projects_left_out_use_it`, `a_move_into_a_project_a_location_does_not_run_is_refused_in_the_dry_run`, `a_deleted_projects_grant_waits_for_its_restore`, `web/e2e/location-grants.test.ts` |
| Locations, keys and runners from a terminal | `ferricheck locations`, `ferricheck runners` | the same routes | `crates/ferricheck/tests/locations.rs` |
| A suite listed on a worker, for a client with no ferridriver | the MCP tool `run_suite_files` | `POST\|GET .../projects/{project}/suite-listings`; job kind `listing` | `e2e.rs` `mcp_agents_run_suites_from_inline_files` |
| Commands signed in as a person, with no key | `ferricheck login`, `logout`, `whoami` | the OAuth endpoints, for the API's resource | `crates/ferricheck/tests/login.rs` |
| A tunnel's keys, rotated without an outage | Tunnel, Keys; Add an agent; `ferricheck tunnels keys`; `FERRICHECK_TUNNEL_KEY` on the agent | `POST\|GET .../tunnels/{id}/keys`, `DELETE .../keys/{key}?disconnect=` | `tunnels.rs` `keys_overlap_and_revoke_with_or_without_their_agents`, `e2e.rs` `a_tunnel_rotates_its_key_without_a_failed_connection`, `web/e2e/tunnels.test.ts` |
| A tunnel's status and agents, kept 30 days | Tunnels list and Tunnel, Agents; `ferricheck tunnels get`; the MCP tool `get_tunnel` | `status`, `attention`, `recent` on a tunnel, `GET .../tunnels/{id}/agents`, `POST .../agents/{agent}/disconnect` | `tunnels.rs` `status_follows_the_agents`, `disconnecting_an_agent_drops_it_alone`, `agents_follow_their_tunnel_and_survive_a_rename` |
| A tunnel's offline alert | Tunnel, Settings, Offline alert | `offlineAlertMinutes` on the tunnel | `tunnels.rs` `the_offline_alert_fires_once_with_checks_and_recovers` |
| A run whose tunnel had no agent, not judged | none: the run reads Not judged and names the tunnel | `errorCause: tunnel_offline`, `tunnel` and `GET .../runs/{id}/traffic` on a run | `e2e.rs` `a_check_through_a_tunnel_with_no_agent_is_not_judged`, `engine.rs` `a_run_whose_tunnel_had_no_agent_is_never_judged_nor_retried_elsewhere` |
| Traffic through a tunnel, filtered | Tunnel, Traffic | `GET .../tunnels/{id}/streams?outcome=&kind=&host=&since=` | `web/e2e/tunnels.test.ts` |
| Health probes on an agent | `--health-addr` on `ferricheck-tunnel` (or `ferricheck-runner tunnel`) | `/healthz`, `/readyz` | `ferricheck-tunnel` `readyz_flips_on_the_first_accepted_socket` |
| Refusing agents older than a version | `FERRICHECK_MIN_TUNNEL_VERSION` on the control plane | `426` on the agent's socket; `versionStatus` on an agent | `tunnels.rs` `agents_older_than_the_minimum_are_refused` |
| Tunnels from a terminal | `ferricheck tunnels list\|get\|create\|keys\|allowlist\|delete` | the same routes | `crates/ferricheck/tests/tunnels.rs` |
| Public pools that take only sandboxed runners | `FERRICHECK_SANDBOX` on the runner; staff make a public pool's keys | `403` on register, claim and heartbeat for a runner without a sandbox | `isolation.rs` `a_public_pool_takes_only_sandboxed_workers`, `a_public_pool_registers_only_sandboxed_runners`, `the_database_keeps_public_pools_sandboxed` |
| Each browser job in a pod of its own on Kubernetes | `FERRICHECK_SANDBOX=kubernetes` on the runner; the Helm chart's `runner.sandbox` | none | `ferricheck-runner` `sandbox::pod` tests, `ferricheck-sandbox` `only_a_connection_with_the_token_becomes_the_pipe` |
| Nothing of an archived project | Project settings, General, Archive; `ferricheck projects archive` | `POST .../projects/{project}/archive` | `e2e.rs` `an_archived_projects_checks_do_not_run`, `projects.rs` `archive_pauses_exactly_the_enabled_checks_and_unarchive_restores_them` |

A browser check's capabilities reach ferridriver the same way on any
runner: a runner that joined with a key and one added by hand run the same
jobs, matched on what each advertises.

A check's runner labels are matched like a suite's: a runner takes its
runs only when it carries every one, from `--labels` or its key. The
check form says when no runner at a chosen location carries them, and
such runs are recorded as not run 30 seconds after they fall due. The
cap counts the jobs a location's runners hold, offered or running, and is
read without locking the location, so two runners asking at once may pass
it by one claim's batch. A location limited to chosen projects is offered
to no other project, and work of another project that reaches its queue
regardless is never claimed and is recorded as not run after the same 30
seconds.

## Who hears about a run

| Capability | Where it is set | API | Test |
|---|---|---|---|
| A project's alert routes, beside the organization's it inherits | The project's Alerts, Routes; `[[alerts.route]]` in a deploy file; `ferricheck routes`; the MCP tools `list_alert_routes`, `create_alert_route`, `update_alert_route`, `delete_alert_route` | `.../projects/{project}/alert-routes` | `inheritance.rs` `an_incident_notifies_its_projects_routes_and_the_organizations`, `project_admins_edit_their_projects_routes_and_windows_only`, `web/e2e/inheritance.test.ts` |
| Routes for every project, and every reached project's | Alerts, Routes, at organization level | `/orgs/{org}/alert-routes` (`?project=`) | same tests, `sections.rs` `sections_list_the_projects_the_caller_reaches` |
| Severity routing, and a fallback for what no route covers | Alerts, Routes; `ferricheck routes add --severity`; `severities` in `[[alerts.route]]` and the MCP route tools | `/orgs/{org}/alert-routes` (`severities`, `fallback`) | `engine.rs` `severities_choose_the_route_and_the_fallback_takes_the_rest` |
| Alerts about locations, runners and tunnels as routes | Alerts, Routes, For "Locations, runners and tunnels" or "Its tunnels' alerts"; `ferricheck routes add --infrastructure`; `subject` in deploy files and MCP | `subject: infrastructure` | `engine.rs` `infrastructure_routes_send_to_channels`, `observability.rs` `location_health_alerts_go_to_the_infrastructure_routes_or_the_admins` |
| Who hears when a check fails | A check's Alerts tab | `.../checks/{id}/alerting` | `engine.rs` `severities_choose_the_route_and_the_fallback_takes_the_rest`, `web/e2e/alerting.test.ts` |
| Escalation that repeats and outlives acknowledgement | Alerts, Escalation policies, a policy's page | `/orgs/{org}/escalation-policies` (`steps[].targets`, `repeat`, `repeatAfterMinutes`, `ackTimeoutMinutes`) | `engine.rs` `reminders_repeat_until_someone_acknowledges`, `an_acknowledgement_that_times_out_pages_again` |
| An open incident keeps its paging and tells everyone paged when it ends | Automatic | `escalation_runs`, `escalation_recipients` | `engine.rs` `changing_routes_mid_incident_changes_neither_its_paging_nor_who_hears_it_end` |
| On-call schedules: rotations, weekly hours, overrides, gaps | Alerts, On call, a schedule's page and its Rotations; `ferricheck oncall list`, `ferricheck oncall override`; the MCP tools `who_is_on_call`, `create_override` | `/orgs/{org}/schedules`, `.../schedules/{id}/shifts`, `.../schedules/{id}/overrides`, `/orgs/{org}/on-call` | `alerting.rs` `schedules_rotate_stack_and_let_members_take_cover`, `someone_leaving_leaves_the_rotations_and_the_admins_hear_of_it`, `oncall.rs` `shifts_rotate_layers_stack_and_overrides_win` |
| A policy pages whoever is on call and members, the way each asked | Escalation policy steps; Account, How you are paged and Push; `ferricheck policies list`; the MCP tool `list_escalation_policies` | `steps[].targets` (`schedule`, `member`), `/me/paging`, `/me/paging/rules`, `/me/paging/browsers` | `engine.rs` `a_policy_pages_whoever_is_on_call_the_way_they_asked`, `a_page_waiting_on_its_delay_is_not_sent_once_acknowledged`, `alerting.rs` `people_choose_how_they_are_paged_and_subscribe_to_their_shifts` |
| Your shifts in your own calendar | Account, Your on-call shifts | `/me/shifts`, `POST /me/calendar-token`, `/calendar/{token}` | `alerting.rs` `people_choose_how_they_are_paged_and_subscribe_to_their_shifts` |
| Acknowledge or resolve from the email, push notification or chat message | The link in each page, `/respond/{token}`; push notifications' Acknowledge and Resolve | `GET/POST /respond/{token}` | `engine.rs` `a_paged_person_acknowledges_from_the_link_they_were_sent`, `web/e2e/alerting.test.ts` |
| Acknowledgements and resolutions from PagerDuty, JSM and incident.io | A channel's page (the address) and Edit, Signing secret | `POST /inbound/{channel}` | `engine.rs` `an_incident_tool_acknowledges_and_resolves_what_it_was_sent`, `inbound.rs` unit tests |
| A page held by a mute or maintenance goes out when it ends | Automatic | | `engine.rs` `an_incident_opened_while_muted_pages_once_the_mute_ends` |
| Deleting a channel, policy or schedule in use is refused, naming what uses it (routes, policies, suites, open incidents); channels and schedules restore for 30 days | Alerts, Channels and Escalation policies | `DELETE .../channels/{id}` (`409`), `POST .../channels/{id}/restore`, `DELETE .../escalation-policies/{id}` (`409`) | `alerting.rs` `escalation_policies_keep_their_steps_in_order` |
| A channel's health, use and what it was sent | Alerts, Channels, a channel's page; `ferricheck channels`; the MCP tool `list_channels` | `/orgs/{org}/channels`, `/orgs/{org}/channels/{id}` (`health`, `usedBy`, `stats`, `uses`) | `governance.rs` `a_failing_channel_says_so_on_its_page_the_incident_and_to_admins`, `web/e2e/alerting.test.ts` |
| The delivery log at both levels, every attempt and the message sent | Alerts, Deliveries; `ferricheck deliveries`; the MCP tool `list_deliveries` | `/orgs/{org}/deliveries`, `.../projects/{project}/deliveries`, `/orgs/{org}/deliveries/{id}` | same tests, `governance.rs` `webhooks_are_standard_webhooks_with_rotation_events_and_a_delivery_log` |
| Whom an incident paged and whether it arrived | The incident's Paging section and timeline; the MCP tool `get_incident_paging` | `.../incidents/{id}/paging` | `governance.rs` `a_failing_channel_says_so_on_its_page_the_incident_and_to_admins` |
| A project's maintenance windows, beside the organization's | Project, Maintenance; `[[maintenance]]` in a deploy file; `ferricheck maintenance`; the MCP tools `list_maintenance_windows` and the rest | `.../projects/{project}/maintenance` | `inheritance.rs` `an_organization_window_silences_every_project_and_a_projects_only_its_own`, `web/e2e/inheritance.test.ts` |
| Routes and windows as code, idempotent and exported | `ferricheck deploy`, `ferricheck export` | `.../deploy`, `.../export` | `inheritance.rs` `deploying_routes_and_windows_is_idempotent_and_prunes`, `crates/ferricheck/src/deploy.rs` `routes_and_windows_read_back_as_they_were` |
| The incidents inbox across projects | All incidents, Project facet; `ferricheck incidents list`; the MCP tool `list_org_incidents` | `GET /orgs/{org}/incidents?project=` | `inheritance.rs` `the_inbox_lists_the_projects_each_person_reaches`, `web/e2e/inheritance.test.ts` |

## Incidents and what customers read

| Capability | Where it is set | API | Test |
|---|---|---|---|
| Incidents numbered and found by number, severity and words | Incidents, filters; `ferricheck incidents list\|get 42`; the MCP tools `list_incidents`, `list_org_incidents` | `GET .../incidents?status=&severity=&q=&parent=` | `incidents.rs` `incidents_are_numbered_and_filtered_on_the_server`, `web/e2e/incidents.test.ts` |
| A false alarm resolved as not an incident | Resolve, Not an incident; `ferricheck incidents resolve 42 --not-an-incident`; `resolve_incident` | `POST .../incidents/{id}/resolve` (`resolution`) | `incidents.rs` `an_incident_says_what_the_caller_may_do_with_it`, `crates/ferricheck/tests/incidents.rs` |
| An incident attached to the outage it is part of, its paging stopped | Incident menu, Attach to incident; `ferricheck incidents attach 42 --to 43`; `update_incident` `parent_id` | `PATCH .../incidents/{id}` (`parentId`) | `incidents.rs` `an_incident_attaches_to_one_open_parent_across_projects`, `attaching_needs_respond_rights_in_the_parents_project`, `engine.rs` `attaching_an_incident_stops_its_escalation`, `web/e2e/incidents.test.ts` |
| A status report published from an incident, updated and resolved with it | Incident, Publish to a status page; `ferricheck incidents publish\|status-update`; `publish_incident`, `post_status_update` | `/orgs/{org}/status-pages/{id}/reports` | `incidents.rs` `a_report_tells_an_incident_from_first_update_to_resolved`, `web/e2e/incidents.test.ts` |
| The agent investigating an incident as it opens, repairing a drifted check as the project's autonomy allows | Settings, Agent; Incident, Investigate with the agent | `PUT .../agent-settings`, `POST .../incidents/{id}/agent` | `agent.rs` `the_incident_agent_repairs_a_drifted_check`, `web/e2e/agent.test.ts` |
| Nothing a page says makes the agent delete, publish or print a secret | none | none | `agent.rs` `a_page_cannot_make_the_agent_delete_publish_or_reveal` |
| Components drafting or publishing a report when their checks fail | Status page, Components, automation | `.../status-pages/{id}/components` (`automation`) | `incidents.rs` `a_person_writing_takes_a_report_out_of_automation`, `web/e2e/incidents.test.ts` |
| Readers subscribing by email, webhook or feed | Public page, Subscribe; Status page, Subscribers; `ferricheck status-pages subscribers` | `/public/status/{page}/subscriptions`, `/public/subscriptions/{token}` | `subscribers.rs`, `web/e2e/incidents.test.ts` |
| A postmortem with key events and follow-ups, published under the report | Incident, Postmortem; Incidents, Follow-ups; `ferricheck incidents postmortem\|follow-ups`; `get_postmortem`, `write_postmortem`, `list_follow_ups`, `add_follow_up` | `.../incidents/{id}/postmortem`, `.../follow-ups` | `incidents.rs` `a_postmortem_is_written_followed_up_and_published`, `web/e2e/incidents.test.ts` |
| A status page at a verified custom domain | Status page, Settings, Custom domain; `ferricheck status-pages domain` | `POST .../status-pages/{id}/domain/verify`, `GET /public/domains/check` | `incidents.rs` `a_custom_domain_answers_once_its_dns_points_here`, `web/e2e/incidents.test.ts` |
| A page's logo, accent and time zone | Status page, Settings, Appearance; `ferricheck status-pages appearance` | `PUT .../status-pages/{id}/logo`, `PATCH .../status-pages/{id}` | `incidents.rs` `a_page_carries_its_logo_accent_and_time_zone`, `web/e2e/incidents.test.ts` |
| Maintenance windows announced on a page, moved along at their times | Status page, Reports, Announce maintenance; a window's menu; `ferricheck status-pages announce` | `/orgs/{org}/status-pages/{id}/announcements` | `incidents.rs` `announced_maintenance_is_scheduled_started_and_completed_with_its_window`, `a_repeating_window_is_told_one_occurrence_at_a_time_and_cancelled_with_it`, `web/e2e/incidents.test.ts` |

## Reliability, security, and self-hosting operations

| Capability | Where it is set | API / CLI / Terraform | Test |
|---|---|---|---|
| Multi-window, multi-burn-rate SLOs (availability & latency budgets) | Project, SLOs; `ferricheck slos`; `ferricheck_slo`; MCP `list_slos`, `get_slo`, `create_slo`, `delete_slo` | `/orgs/{org}/projects/{project}/slos`, `.../slos/{id}/status` | `ferricheck-server` `api::slos` `openapi_routes_are_well_formed`, `duplicate_burn_rate_rule_names_are_rejected`, `web/test/slo.test.ts` |
| Change events (deploys, config, feature flags, incidents) & inbound webhook sources | Project, Change events; `ferricheck change-events`; `ferricheck_change_event_source`; MCP `list_change_events`, `create_change_event`, `delete_change_event` | `/orgs/{org}/projects/{project}/change-events`, `.../change-event-sources`, `POST /inbound/change-events/{source}` | `ferricheck-server` `api::change_events` `source_providers_round_trip_and_secrets_are_random_hex`, `web/test/change-events-overlay.test.ts` |
| Web Bot Auth (RFC 9421 Ed25519 signing keys & public JWK directory) | Project settings, Web Bot Auth; `ferricheck bot-auth`; MCP `list_bot_auth_keys`, `rotate_bot_auth_key`, `revoke_bot_auth_key` | `/orgs/{org}/projects/{project}/bot-auth/keys`, `GET /orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory` | `ferricheck-server` `api::bot_auth` `persisted_directory_lifecycle_handles_rotation_expiration_revocation_and_404`, `authenticated_rotation_listing_revocation_and_directory_e2e` |
| SIEM audit streaming (S3, Splunk HEC, generic HMAC webhook, Datadog Logs v2, Elasticsearch/OpenSearch) | Organization settings, Audit destinations; `ferricheck audit-destinations`; `ferricheck_audit_destination` | `/orgs/{org}/audit-destinations` | `audit_destinations.rs`, `ferricheck-server` `audit_stream` `webhook_ndjson_and_hmac_sha256_signature_match_exact_body`, `datadog_v2_batch_formats_structured_log_entries`, `elastic_bulk_formats_ndjson_action_and_source_pairs` |
| Zero-config single-box self-hosting & Day-2 lifecycle | `ferricheck selfhost init --up`, `doctor`, `backup`, `restore`, `upgrade` | `deploy/compose/selfhost.yaml` | `crates/ferricheck/src/selfhost.rs` `init_writes_selfhost_yaml_and_env_with_0600_and_refuses_overwrite_without_force`, `verify_backup_checks_manifest_sha256_and_restore_requires_yes` |
| Staff Instance Admin & live diagnostics | Admin dashboard (staff accounts; `ferricheck-server operator grant --staff`) | `GET /api/v1/admin/diagnostics`, `GET /api/v1/admin/organizations`, `PUT /api/v1/admin/organizations/{id}/plan` | `ferricheck-server` `api::admin` `instance_diagnostics_serializes_camel_case_with_zero_secrets` |

## Every surface takes the same shape

`conformance.rs` `deploys_and_agents_set_the_same_options` deploys a check
and has an agent create another over MCP, each with the newer context
options, and both pages report them. The deploy file's keys are the API's,
read by `crates/ferricheck/src/deploy.rs`
`every_browser_option_is_a_key_of_the_file`.

## Not available

- A private CA or client certificate for the browser (`config.tls` on a
  browser check, and a location's TLS defaults) is kept but not applied:
  ferridriver's test runner has no `clientCertificates` option.
