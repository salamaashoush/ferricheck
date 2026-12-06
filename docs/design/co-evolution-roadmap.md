# Co-Evolution Roadmap: ferridriver and ferricheck

Master cross-repository execution plan coordinating `ferridriver` (engine, CLI, MCP, session host, audit/heap/perf libraries) and `ferricheck` (control plane, runner, sandbox, web UI, built-in agents) across Waves 1, 2, and 3.

Pinned baselines as of this document:

- `ferridriver`: `0.8.1` at commit `27daa2a4` (`main`), Rust 1.98, edition 2024.
- `ferricheck`: `0.1.0` at commit `cf5a08ed` (`feat/selfhost-agentic-overhaul`), `PROTOCOL_VERSION = 5`, latest SQL migration `0223_session_display.sql`.

Companion wire-level specifications:

- Wave 2: [`worker-and-sessions-v2.md`](./worker-and-sessions-v2.md)
- Wave 3: [`ai-era-checks-and-agents.md`](./ai-era-checks-and-agents.md)

## Guiding invariants

1. **Engine first, platform second.** Browser automation, session streaming, emulation, security enforcement, audit/heap analysis, RFC 9421 signing, and deterministic healing live in `ferridriver` first so local developers and `ferridriver mcp` get the exact behavior `ferricheck` runners execute.
2. **One queue, one runner binary, one test store.** Every new check kind (`audit`, `heap`, `mcp`, `llm`, `webmcp`) and mobile execution target rides the existing `jobs` queue, `claim_candidates` capability matcher, `runs`/`test_results` schema, and `ferricheck runner` binary.
3. **Strict multi-tenant isolation.** On `Isolation::Sandbox` pools, no container or browser process is ever reused across tenants or jobs. Warm standby sandboxes pre-boot empty and are destroyed unconditionally after one job.
4. **AI never sits in the scheduled run path.** Scheduled checks execute deterministic scripts, HTTP/MCP/LLM probes, or Rust audit/heap engines. Optional LLM judges are explicitly sampled and budgeted; agents propose repairs as diffs or Git PRs and never weaken assertions.
5. **Non-overlapping ownership.** Every wave decomposes into parallel tracks with disjoint crate, file, and SQL migration number ranges so agent fleets merge without conflict.

## Version and protocol compatibility matrix

| Milestone | `ferridriver` version | `ferricheck` `PROTOCOL_VERSION` | Migration range | Breaking / Upgrade Notes |
| --- | --- | --- | --- | --- |
| Baseline (HEAD) | `0.8.1` (`27daa2a4`) | `5` | `0001..=0223` | Current `feat/selfhost-agentic-overhaul` baseline. |
| Wave 1 (In Flight) | `0.8.2` | `5` | `0224..=0227` | Core parity, MCP security baseline, perf/audit runner & UI alignment. |
| Wave 2 | `0.9.0` | `6` | `0228..=0234` | `ferridriver worker`, unified `ferridriver-session` v2 verbs, `allow.navigate` + `fill_secret` + WebMCP confirmation, `audit` & `heap` check kinds. |
| Wave 3 | `0.10.0` | `7` | `0235..=0249` | `mcp`/`llm`/`webmcp` checks, RFC 9421 Web Bot Auth, healing metadata + `trace_inspect` + `init --agents`, GitOps PRs, `SuiteTriage`, Change Events, OTLP v2, SLO burn-rate alerts, Android/iOS runners. |

### `ferricheck/Cargo.toml` workspace dependency expansion

Today `ferricheck` pins four `ferridriver` library crates (`ferridriver-perf`, `ferridriver-trace`, `ferridriver-types`, `ferridriver-viewer`). Waves 2 and 3 add three more library dependencies (none of which pull in browser launching or QuickJS into `ferricheck-server`):

| Crate | Added in | Consumers in `ferricheck` | Purpose |
| --- | --- | --- | --- |
| `ferridriver-audits` | Wave 2 (Track 2D) | `ferricheck-core`, `ferricheck-runner` | Shared `AuditScores`, `AuditBudget`, `AuditReport`, security header audit IDs. |
| `ferridriver-heap` | Wave 2 (Track 2D) | `ferricheck-core`, `ferricheck-runner` | `LeakOptions`, `LeakReport`, `HeapSummaryReport` for `kind: heap`. |
| `ferridriver-session` | Wave 2 (Track 2B) | `ferricheck-runner` | Wire types (`Command`, `ServerFrame`, `EventPayload`, `EmulationPatch`) for unified session driver. |

## Cross-repo dependency DAG

```mermaid
flowchart LR
  subgraph W1["Wave 1: Foundation"]
    W1_FD_CORE["FD: core-parity"]
    W1_FD_SEC["FD: mcp-security"]
    W1_FC_PERF["FC: perf-audit-runner"]
    W1_FC_UI["FC: platform-ui"]
  end

  subgraph W2["Wave 2: Worker, Sessions v2, Security, Audits"]
    W2_FD_WORKER["FD-2A: worker daemon + bytecode cache"]
    W2_FD_SESS["FD-2B: session v2 + browser serve all engines"]
    W2_FD_SEC["FD-2C: allow.navigate + fill_secret + WebMCP confirm"]
    W2_FC_WORKER["FC-2A: runner worker pool + standby sandboxes"]
    W2_FC_SESS["FC-2B: unified session driver (shrink cdp/engine.rs)"]
    W2_FC_SEC["FC-2C: runner/agent security wiring"]
    W2_FC_AUDIT["FC-2D: audit + heap check kinds"]
  end

  subgraph W3["Wave 3: AI-Era Checks, Bot Auth, Healing, Platform"]
    W3_FD_BOT["FD-3B: RFC 9421 Web Bot Auth signer"]
    W3_FD_HEAL["FD-3C: locator bundle + trace_inspect + init --agents"]
    W3_FC_AI["FC-3A: mcp + llm + webmcp check kinds"]
    W3_FC_BOT["FC-3B: project signing keys + .well-known dir"]
    W3_FC_AGENTS["FC-3D1: GitOps PR + SuiteTriage + Change Events"]
    W3_FC_OBS["FC-3D2: OTLP step spans/metrics + SLO burn-rate"]
    W3_FC_MOBILE["FC-3D3: managed Android/iOS runners"]
  end

  W1_FD_CORE --> W2_FD_WORKER
  W1_FD_CORE --> W2_FD_SESS
  W1_FD_SEC --> W2_FD_SEC
  W1_FC_PERF --> W2_FC_AUDIT
  W1_FC_UI --> W2_FC_AUDIT

  W2_FD_WORKER --> W2_FC_WORKER
  W2_FD_SESS --> W2_FC_SESS
  W2_FD_SEC --> W2_FC_SEC
  W2_FC_WORKER --> W2_FC_AUDIT

  W2_FD_SEC --> W3_FD_BOT
  W2_FD_SEC --> W3_FC_AI
  W2_FC_WORKER --> W3_FC_AI
  W3_FD_BOT --> W3_FC_BOT
  W3_FD_HEAL --> W3_FC_AGENTS
  W2_FC_AUDIT --> W3_FC_OBS
  W2_FC_WORKER --> W3_FC_MOBILE
```

## Wave breakdown and ownership maps

### Wave 1: Baseline parity and stabilization (in flight)

Wave 1 lands on `ferridriver` `0.8.2` and `ferricheck` `feat/selfhost-agentic-overhaul` before Wave 2 branches cut.

| Track | Repo / Branch | Owned Crates & Paths | Scope |
| --- | --- | --- | --- |
| 1A | `ferridriver` (`feat/fd-core-parity`) | `crates/ferridriver`, `crates/ferridriver-perf`, `crates/ferridriver-audits`, `crates/ferridriver-trace` | Lighthouse 13.7 parity, HAR/trace completeness, cross-engine parity fixes. |
| 1B | `ferridriver` (`feat/fd-mcp-security`) | `crates/ferridriver-mcp`, `crates/ferridriver-config`, `crates/ferridriver-script` | MCP security baseline, secret redaction in MCP replies, script sandbox hardening. |
| 1C | `ferricheck` (perf/audit runner) | `crates/ferricheck-runner/src/exec/{perf,accessibility}.rs`, `crates/ferricheck-core/src/{accessibility,protocol}.rs` | Runner alignment with `ferridriver-perf` & Lighthouse 13.7 scoring, coverage/bootup summaries. |
| 1D | `ferricheck` (platform/UI) | `crates/ferricheck-server/src/api/`, `web/src/` | Live session polish, `wlandr` display, BDD checks, BYOK AI config, suite triage UI. |

### Wave 2: Warm execution, unified sessions, engine security, audit and heap checks

Detailed wire contracts live in [`worker-and-sessions-v2.md`](./worker-and-sessions-v2.md). All four tracks run in parallel once Wave 1 merges; within each track, the `ferridriver` PR merges and bumps the commit pin before the corresponding `ferricheck` PR finalizes integration tests.

| Track | Repo | Owned Crates & Files (Exclusive) | SQL Migrations | Depends On |
| --- | --- | --- | --- | --- |
| 2A-FD | `ferridriver` | `crates/ferridriver-cli/src/commands/worker.rs`, `crates/ferridriver-cli/src/cli/worker.rs`, `crates/ferridriver-script/src/bytecode_cache.rs`, `crates/ferridriver-testjs/src/cache.rs`, `crates/ferridriver/src/pool.rs` | None | Wave 1 |
| 2A-FC | `ferricheck` | `crates/ferricheck-runner/src/worker/{mod,client,pool}.rs`, `crates/ferricheck-runner/src/sandbox/standby.rs`, `crates/ferricheck-runner/src/exec/{browser,suite}.rs`, `crates/ferricheck-sandbox/src/main.rs` | None | 2A-FD |
| 2B-FD | `ferridriver` | `crates/ferridriver-session/src/{protocol,pacer,emulation,picker,evidence,drive,browser_dispatch}.rs`, `crates/ferridriver/src/{picker,browser_server}.rs`, `crates/ferridriver-cli/src/commands/browser.rs` | None | Wave 1 |
| 2B-FC | `ferricheck` | `crates/ferricheck-runner/src/session/{driver,served,cdp,engine,evidence,mod}.rs`, `crates/ferricheck-core/src/{session,recording}.rs` | None | 2B-FD |
| 2C-FD | `ferridriver` | `crates/ferridriver-config/src/{navigation,secrets}.rs`, `crates/ferridriver/src/{navigation_policy,secret_fill,web_mcp}.rs`, `crates/ferridriver-mcp/src/tools/{content,webmcp}.rs` | None | Wave 1 |
| 2C-FC | `ferricheck` | `crates/ferricheck-server/src/agent/{browser,tools,run}.rs`, `crates/ferricheck-server/src/api/sessions/mod.rs`, `crates/ferricheck-runner/src/secrets.rs`, `crates/ferricheck-core/src/policy.rs` | `0228_secret_origin_scopes.sql` | 2C-FD |
| 2D-FC | `ferricheck` | `crates/ferricheck-core/src/{audit,heap,check,model,protocol}.rs`, `crates/ferricheck-runner/src/exec/{audit,heap,mod}.rs`, `crates/ferricheck-server/src/api/checks.rs`, `crates/ferricheck-server/src/engine/record.rs`, `web/src/components/app/{audit,heap}-*.tsx` | `0229_audit_heap_checks.sql`, `0230_audit_scores_hourly.sql` | Wave 1 (uses 2A-FC when available, falls back to CLI) |

**Shared-file merge protocol for Wave 2:**
- `crates/ferricheck-core/src/protocol.rs`: Track 2B bumps `PROTOCOL_VERSION = 6`; Tracks 2A/2C/2D add additive `#[serde(default)]` fields on `Capabilities`, `SessionTask`, and `RunDetail` only.
- `crates/ferricheck-runner/src/exec/mod.rs`: Only Track 2D adds `pub mod audit; pub mod heap;`.

### Wave 3: AI-era checks, Web Bot Auth, deterministic healing, autonomous platform

Detailed wire contracts live in [`ai-era-checks-and-agents.md`](./ai-era-checks-and-agents.md).

| Track | Repo | Owned Crates & Files (Exclusive) | SQL Migrations | Depends On |
| --- | --- | --- | --- | --- |
| 3A-FC | `ferricheck` | `crates/ferricheck-core/src/{mcp_check,llm_check,webmcp_check}.rs`, `crates/ferricheck-runner/src/exec/{mcp,llm,webmcp}.rs`, `crates/ferricheck-server/src/engine/llm_judge.rs`, `web/src/components/app/{mcp,llm,webmcp}-*.tsx` | `0235_ai_era_checks.sql` | Wave 2 (2A, 2C) |
| 3B-FD | `ferridriver` | `crates/ferridriver/src/web_bot_auth.rs`, `crates/ferridriver-config/src/web_bot_auth.rs`, `crates/ferridriver/src/backend/{cdp,bidi,webkit}/bot_auth.rs` | None | Wave 2 (2C-FD) |
| 3B-FC | `ferricheck` | `crates/ferricheck-server/src/api/bot_auth.rs`, `crates/ferricheck-server/src/bot_auth.rs`, `crates/ferricheck-core/src/bot_auth.rs`, `crates/ferricheck-runner/src/exec/http.rs` | `0236_project_signing_keys.sql` | 3B-FD |
| 3C-FD | `ferridriver` | `crates/ferridriver/src/trace/locators.rs`, `crates/ferridriver-trace/src/{heal,model}.rs`, `crates/ferridriver-mcp/src/tools/trace.rs`, `crates/ferridriver-cli/src/commands/init_agents.rs` | None | Wave 2 |
| 3D1-FC | `ferricheck` | `crates/ferricheck-server/src/api/{git_integrations,change_events}.rs`, `crates/ferricheck-server/src/gitops.rs`, `crates/ferricheck-server/src/agent/{suite_triage,mod,tools,prompts}.rs`, `crates/ferricheck/src/change_events.rs` | `0237_git_integrations.sql`, `0238_suite_triage_agent.sql`, `0239_change_events.sql` | 3C-FD |
| 3D2-FC | `ferricheck` | `crates/ferricheck-server/src/notify/otlp.rs`, `crates/ferricheck-server/src/api/{observability,slos}.rs`, `crates/ferricheck-server/src/engine/slos.rs`, `web/src/routes/$org/$project/slos/*` | `0240_otlp_metrics.sql`, `0241_slos.sql` | Wave 2 (2D) |
| 3D3-FC | `ferricheck` | `crates/ferricheck-core/src/mobile.rs`, `crates/ferricheck-runner/src/mobile/{mod,android,ios}.rs`, `crates/ferricheck-server/src/engine/scheduler.rs`, `crates/ferricheck-server/src/api/locations.rs` | `0242_mobile_capabilities.sql` | Wave 2 (2A) |

## Cross-repo integration and pin update sequence

1. **Before merging a `ferridriver` track**: pass all `ferridriver` verification gates (`just check`, crate unit/integration tests, differential tests if touching perf/heap/audits). Tag pre-release or merge to `ferridriver` `main`.
2. **Pin update in `ferricheck`**: run `cargo update -p ferridriver-perf -p ferridriver-trace -p ferridriver-types -p ferridriver-viewer` (plus newly added `ferridriver-audits`, `ferridriver-heap`, `ferridriver-session`), update the pinned `ferridriver` binary version in `Dockerfile`, `Dockerfile.sandbox`, and `.github/workflows/ci.yml`.
3. **Database migrations**: each track owns its reserved migration slot above. Before merging to `main`, run `cargo sqlx prepare --workspace` so `.sqlx/` offline metadata stays current and `crates/ferricheck-server/tests/migrations.rs` passes.
4. **OpenAPI and TypeScript types**: regenerate OpenAPI schemas (`ferricheck-server` `ApiDoc`) and frontend types (`web`) in the track that modifies API routes.

## Verification gates

Every wave must satisfy all gates below before advancing to the next wave.

### Gate W1 (Foundation exit criteria)

- `ferridriver`: `cargo test --workspace --lib`, `cargo test -p ferridriver-perf --test lighthouse`, `cargo test -p ferridriver-heap --test differential`, `cargo clippy --workspace --all-targets -- -D warnings`.
- `ferricheck`: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `just web-check`, `crates/ferricheck-server/tests/migrations.rs` green.

### Gate W2 (Wave 2 exit criteria)

- **Worker performance & isolation**:
  - Warm `ferridriver worker` p95 job startup overhead < 80 ms on repeated monitor runs (measured against cold `ferridriver test` baseline).
  - Cross-job isolation test: job A sets cookies, `localStorage`, IndexedDB, service worker, and global JS vars; job B on the same warm browser sees empty storage and clean realm.
  - RSS & run-count recycle test: setting `--max-runs 3` or low `--max-rss-mb` recycles the browser cleanly without dropping in-flight jobs or leaking child processes.
  - Sandbox standby isolation test: standby container is verified empty prior to assignment and `docker/podman inspect` returns 404 after job completion.
- **Sessions v2 parity**:
  - Unified `session/driver.rs` passes `crates/ferricheck-server/tests/sessions.rs` across Chromium, Firefox, and WebKit: adaptive quality hysteresis, lossless settle PNG, runtime `emulation.set` (with explicit `unsupported` list), cross-iframe `<select>` picker, and replay evidence redaction.
  - Net deletion of >= 2,500 lines from `crates/ferricheck-runner/src/session/{cdp,engine,evidence}.rs`.
- **Engine security**:
  - `allow.navigate` blocks direct navigation, 302 redirect chains, and DNS-rebinding targets resolving to `127.0.0.1`, `10.0.0.0/8`, `169.254.169.254`, and `::1`.
  - `fill_secret` refuses mismatched origins and cross-origin iframes; value never appears in MCP response, JS console, trace zip, or error context.
  - WebMCP `consequential` tool call blocks without confirmation token / elicitation approval and succeeds once approved.
- **Audit and Heap checks**:
  - `kind: audit` fails on breached security header or category budget and uploads `audit-report.html` + `audit-report.json`.
  - `kind: heap` detects a synthetic detached-DOM and closure leak fixture (`tests/fixtures/leak.html`) and reports dominator chains + retaining paths.

### Gate W3 (Wave 3 exit criteria)

- **AI-era checks**:
  - `kind: mcp` verifies OAuth RFC 9728 discovery, detects injected tool schema drift, and asserts Streamable-HTTP tool calls against an in-process `rmcp` mock server.
  - `kind: llm` measures TTFT, tokens/sec, and stream stall against a deterministic mock SSE server; validates JSON Schema and server-side sampled LLM judge metering.
  - `kind: webmcp` verifies `document.modelContext` + `<form toolname>` contracts and rejects unexpected consequential flag removal.
- **Web Bot Auth (RFC 9421)**:
  - Signatures generated by `ferridriver` (Chromium, Firefox, WebKit) and `ferricheck-runner` HTTP checks verify cleanly against an independent RFC 9421 verifier fetching `/.well-known/http-message-signatures-directory`.
  - Key rotation test: both `active` and `retiring` keys verify during overlap window; `revoked` key disappears immediately.
  - Signatures are never attached to non-allowlisted third-party origins.
- **Deterministic healing & agents**:
  - `ferridriver-trace` heals renamed `id`/CSS selectors with >= 0.85 confidence and returns zero heal candidates for assertion failures.
  - `ferridriver mcp` `trace_inspect` returns bounded JSON/Markdown summaries (< 8 KB per call).
  - `ferridriver init --agents` scaffolds valid Planner/Generator/Healer definitions with idempotent `--force` handling.
- **Platform Wave 3**:
  - Incident Agent opens a mocked GitHub PR on a feature branch only; never pushes to default branch; records proposal + PR link.
  - `Kind::SuiteTriage` classifies failures in `suite_test_triage` and clusters shared root causes within budget.
  - Change events appear on check timelines and are readable by Incident and SuiteTriage agents.
  - OTLP exporter emits correlated child step spans (`parentSpanId == root_span_id`) and valid `ExportMetricsServiceRequest` payloads.
  - SLO evaluator fires multi-window burn-rate alerts (14.4x 1h/5m and 6x 6h/30m) accurately using synthetic run streams and clears on recovery.
  - Mobile capability matcher routes Android/iOS jobs exclusively to runners advertising matching `DeviceCapability` slots.
