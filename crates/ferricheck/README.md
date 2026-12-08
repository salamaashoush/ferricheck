# `ferricheck`

The customer-facing `ferricheck` binary: the CLI for driving any ferricheck control plane over its REST API, plus the private-location `runner` and outbound `tunnel` agent.

`ferricheck` links **nothing** of the control plane (`ferricheck-server`, `sqlx`, mail, or billing) — enforced automatically by [`tests/dependencies.rs`](tests/dependencies.rs). Every command supports `--output json` (returning a single `{ ok, data, error }` envelope) and `--log-json`.

## Key Commands

### Self-Hosting & Onboarding

- `ferricheck selfhost init [--up]`, `doctor`, `backup`, `restore`, `upgrade` — single-box self-hosting setup (writes `selfhost.yaml` and `0600` `.env` with cryptographic secrets) and Day-2 lifecycle management.
- `ferricheck login`, `logout`, `whoami` — interactive OAuth browser or device-code sign-in with automatic token renewal (no API key needed locally).
- `ferricheck init` — scaffold a `ferricheck.toml` project declaration.
- `ferricheck record <url> [--format test|bdd|rust] [--browser chromium|firefox|webkit]` — launch `ferridriver codegen` interactively to record TypeScript specs, Gherkin BDD features, or Rust tests.
- `ferricheck migrate playwright [--dir ./e2e] [--write] [--ci github|gitlab]` — scan an existing Playwright suite, generate `ferridriver.toml` with `@playwright/test` aliasing, flag unsupported patterns, and emit ready-to-commit CI YAML.

### Monitoring-as-Code & CI Execution

- `ferricheck test` — run checks from `ferricheck.toml` once (locally or on a location) without deploying them.
- `ferricheck deploy [--dry-run]`, `export` — idempotently sync or export checks, variables, alert routes, and maintenance windows.
- `ferricheck run` — execute a `ferridriver` JS/TS or Gherkin BDD suite across a location's runners with matrix legs, failed-only reruns, JUnit/JSON/Markdown/HTML/CTRF/SARIF reporters, GitHub Check Runs & PR comments (`--github-status --pr-comment`), and GitLab commit statuses & MR notes (`--gitlab-status --mr-comment`).
- `ferricheck trigger` — trigger deployed checks on demand by ID, tag, or project (`--wait` exits non-zero on failure).

### Live Sessions, Agents & Visual Baselines

- `ferricheck session open | end` — open remote CDP/MCP/recorder browser sessions on a location (including via tunnels) for CI or agents.
- `ferricheck agent write | get | approve | ...` — drive the built-in browser agent from the terminal and review proposals.
- `ferricheck visual merge` — promote a branch's approved visual baselines onto the default branch.

### Operations, SRE & Security

- `ferricheck checks`, `runs` — inspect, pause, resume, trigger checks, and view run root-cause context diffs and network logs.
- `ferricheck slos` — manage and evaluate multi-window, multi-burn-rate Service Level Objectives.
- `ferricheck change-events` — list and record deployment, config, feature-flag, and incident markers.
- `ferricheck bot-auth` — list, rotate, and revoke RFC 9421 Web Bot Auth Ed25519 signing keys.
- `ferricheck incidents`, `status-pages`, `routes`, `maintenance`, `channels`, `policies`, `oncall`, `deliveries` — full incident response and alerting CLI.
- `ferricheck projects`, `variables`, `roles`, `network`, `audit-destinations`, `share`, `locations`, `runners`, `tunnels` — workspace governance and fleet management.
- `ferricheck skills` — print agent-ready Markdown rules, CLI/MCP references, and recipes.

### Execution Daemons

- `ferricheck runner` — join a location with `FERRICHECK_LOCATION_KEY` (`fcl_...`) and execute checks, suites, and sessions (powered by [`ferricheck-runner`](../ferricheck-runner/README.md)).
- `ferricheck tunnel` — run an outbound-only private-network tunnel agent (`FERRICHECK_TUNNEL_KEY=fct_...`) with host/CIDR allowlists and `/healthz`/`/readyz` probes.

## Build & Test

```bash
cargo build --release -p ferricheck
cargo test -p ferricheck
```

See the root [`README.md`](../../README.md) and [`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md) for overall architecture and environment setup.
