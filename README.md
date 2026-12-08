# ferricheck

**Self-hosted synthetic monitoring, CI test suites, visual regression, multi-window SLOs, and AI-native browser automation — powered by Rust, Postgres 18, and [`ferridriver v0.9.0`](https://github.com/salamaashoush/ferridriver).**

[![CI](https://github.com/salamaashoush/ferricheck/actions/workflows/ci.yml/badge.svg)](https://github.com/salamaashoush/ferricheck/actions/workflows/ci.yml)
[![License: FSL-1.1-ALv2](https://img.shields.io/badge/license-FSL--1.1--ALv2-blue.svg)](LICENSE)
[![Rust 2024 | MSRV 1.99](https://img.shields.io/badge/rust-2024%20%7C%20MSRV%201.99-orange.svg)](Cargo.toml)
[![ferridriver v0.9.0](https://img.shields.io/badge/ferridriver-v0.9.0-teal.svg)](https://github.com/salamaashoush/ferridriver/releases/tag/v0.9.0)
[![GHCR Images](https://img.shields.io/badge/ghcr.io-ferricheck-2496ed.svg?logo=docker&logoColor=white)](https://github.com/salamaashoush/ferricheck/pkgs/container/ferricheck)

---

ferricheck runs scheduled checks and CI browser suites from public or private locations, catches regressions with full traces, videos, and visual diffs, tracks multi-window SLO burn rates, pages on-call responders, and publishes live status pages. A built-in agent writes checks from a goal, executes browser tasks, and investigates incidents — while scheduled checks remain fast, deterministic code with no LLM in the execution path.

## 60-Second Self-Host Quickstart

Run the complete single-box stack (Postgres 18, `ferricheck-server` with an embedded runner, and the web app — no S3 or SMTP server required) with zero feature paywalls:

### Option A: One command with the `ferricheck` CLI

```bash
ferricheck selfhost init --up
# Opens http://localhost:3000 — Day-2 helpers:
#   ferricheck selfhost doctor | backup | restore | upgrade
```

### Option B: Directly with Docker Compose

```bash
cd deploy/compose
cp .env.selfhost.example .env
# Generate POSTGRES_PASSWORD and FERRICHECK_SECRET_KEY (openssl rand -base64 32)
docker compose -f selfhost.yaml up -d
# Optional automatic HTTPS via Caddy:
# docker compose -f selfhost.yaml --profile tls up -d
```

Open `http://localhost:3000` to create the first account (automatically granted staff Instance Admin privileges). See [`deploy/README.md`](deploy/README.md) for HA Docker Compose, Kubernetes Helm, and Hetzner Cloud deployments.

## Architecture

```mermaid
flowchart LR
  subgraph Clients["Clients & Automation"]
    CLI["ferricheck CLI"]
    TF["Terraform Provider"]
    MCP["AI Agents (/mcp, 129 tools)"]
    Browser["Users & Status Pages"]
  end

  Web["Web UI (TanStack Start + Bun)"]
  CP["Control Plane (ferricheck-server)"]
  PG[("Postgres 18")]
  Obj[("Object Store (Local FS / S3)")]

  subgraph Execution["Public & Private Locations"]
    Runner["Runner & Sandbox Pool (ferricheck + ferridriver v0.9.0)"]
    Tunnel["Tunnel Agent (ferricheck tunnel)"]
  end

  Browser --> Web
  Web --> CP
  CLI --> CP
  TF --> CP
  MCP --> CP
  CP --> PG
  CP --> Obj
  Runner -- "Outbound HTTPS / WS" --> CP
  Tunnel -- "Outbound WS" --> CP
```

Every control-plane loop is multi-replica safe (`FOR UPDATE SKIP LOCKED`), runners and tunnel agents connect outbound only (zero inbound firewall ports in private networks), and public pools enforce per-job container/pod sandboxing (`--network none` + egress proxy + `StandbyPool` warm containers). Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the full technical design.

## Key Capabilities

| Area | Highlights |
|---|---|
| **14 Check Kinds** | `http`, `multistep` (chained API flows with secret redaction), `tcp`, `dns`, `ssl`, `browser` (Chromium, Firefox, WebKit), `performance` (Web Vitals), `accessibility` (axe-core WCAG + page quality), `audit` (unified Lighthouse + security headers), `heap` (V8 memory-leak diffing), `mcp` (Streamable-HTTP MCP OAuth/schema-drift/tool assertions), `llm` (streaming TTFT, stall detection, JSON Schema, tokens/sec), `webmcp` (Chromium WebMCP site contract checks), and `heartbeat` (dead-man's switch). |
| **Monitoring-as-Code** | Declarative `ferricheck.toml` (`ferricheck init`, `test`, `deploy`, `export`) and the official [Terraform provider](terraform-provider-ferricheck/README.md) covering 15 resources and 3 data sources — plus keyless CI via OIDC federation. |
| **QA & Visual Testing** | Distributed CI test suites (`ferricheck run` for JS/TS specs & Gherkin BDD), interactive `ferricheck record` (`ferridriver codegen` -> TS/BDD/Rust), one-command `ferricheck migrate playwright`, managed visual baselines with **draw-to-mask** ignore regions, **Failure Clusters**, report exports (`junit`, `json`, `markdown`, `html`, `ctrf`, `sarif`), GitHub Check Runs & PR comments, and GitLab commit statuses & MR notes. |
| **SRE & Incident Response** | Multi-window, multi-burn-rate **SLOs** (availability & latency budgets), **Change Events** (CLI, API, and signed inbound webhooks overlaid on timelines), automatic incident grouping & parent-child attachment, severity routing, escalating on-call schedules & overrides, Slack/PagerDuty/JSM/incident.io/email/SMS/webhook channels, postmortems, and custom-domain public status pages. |
| **AI & Agents** | Built-in autonomous agent (`author` checks, `incident` root-cause investigation & drifted-check repair, and `task` goal-driven browser workflows) with human-in-the-loop takeover and approval gates; **129-tool `/mcp` server** including in-band browser session tools (`session_snapshot`, `session_run_script`, `session_screenshot`, `session_extract`, `session_diagnostics`, `session_webmcp_tools`); **multi-provider BYOK AI** (Anthropic, OpenAI-compatible/Ollama/vLLM, Amazon Bedrock). |
| **Enterprise Self-Hosting** | OIDC & SAML 2.0 SSO, SCIM 2.0 directory sync, custom RBAC roles, passkeys/TOTP MFA, **Web Bot Auth (RFC 9421)** Ed25519 signing keys & public JWK directory, **5 SIEM audit sinks** (S3, Splunk HEC, HMAC webhooks, Datadog Logs v2, Elasticsearch/OpenSearch), granular SSRF egress policies, **Staff Instance Admin** live diagnostics, and **zero feature paywalls** on self-hosted installs. |

See [`docs/capabilities.md`](docs/capabilities.md) for the complete test-backed matrix across UI, API, CLI, `ferricheck.toml`, and MCP.

## Local Development Quickstart

### Prerequisites

- **Rust** (Edition 2024, MSRV `1.99.0` via [`rust-toolchain.toml`](rust-toolchain.toml))
- **[`mise`](https://mise.jdx.dev/)** (installs pinned Go `1.27.4` and Bun `1.4.5` from [`mise.toml`](mise.toml))
- **[`just`](https://github.com/casey/just)** and **Docker** (for Postgres 18 and Mailpit)
- **[`ferridriver v0.9.0`](https://github.com/salamaashoush/ferridriver/releases/tag/v0.9.0)** on `PATH` (or via `FERRICHECK_FERRIDRIVER`) with browsers installed:

```bash
ferridriver install chromium axe
```

### Start the stack

```bash
mise install                           # Go 1.27.4 and Bun 1.4.5
cp .env.example .env                   # set FERRICHECK_SECRET_KEY (openssl rand -base64 32)
just up                                # Postgres 18 (:5433) and Mailpit (:1025 / :8025)
just serve                             # ferricheck-server + embedded runner on :8080
cd web && bun install && bun run dev   # web app on :3000 (proxies /api to :8080)
```

For AI check authoring, diagnosis, and autonomous tasks, configure any supported BYOK provider in `.env` (or per organization in **Settings → AI provider**):

- **Anthropic**: `ANTHROPIC_API_KEY=...`
- **OpenAI / OpenAI-compatible (Ollama, vLLM, gateways)**: `FERRICHECK_AI_PROVIDER=openai`, `OPENAI_API_KEY=...`, optional `FERRICHECK_AI_BASE_URL=...`
- **Amazon Bedrock**: `FERRICHECK_AI_PROVIDER=bedrock`, `FERRICHECK_AWS_REGION=...`, and `AWS_BEARER_TOKEN_BEDROCK` (or standard AWS SigV4 credentials)

### Verify & Test

```bash
just check                             # clippy (-D warnings) + rustfmt check
just test                              # workspace unit & integration tests
just generate                          # regenerate OpenAPI, CLI/MCP/TOML refs, web schema types
just audit                             # cargo-deny + bun audit
cd web && bun run check                # typecheck, lint, format:check, contrast, unit tests
just terraform                         # Go vet, unit tests, and tfplugindocs
```

## Monorepo Layout

| Path | Description |
|---|---|
| [`crates/ferricheck/`](crates/ferricheck/README.md) | Customer-facing `ferricheck` binary: CLI (`selfhost`, `init`, `record`, `migrate`, `deploy`, `run`, `session`, `agent`, `slos`, `change-events`, `bot-auth`, ...), private-location `runner`, and outbound `tunnel` agent. |
| [`crates/ferricheck-server/`](crates/ferricheck-server/README.md) | Operator `ferricheck-server` binary & library: axum REST API, 129-tool `/mcp`, Postgres 18 scheduler/engine/notifier, session `gateway`, multi-provider AI, SIEM streaming, and `migrate`/`keys`/`operator`/`openapi` commands. |
| [`crates/ferricheck-runner/`](crates/ferricheck-runner/README.md) | Execution engine powered by `ferridriver v0.9.0`, egress proxy, Docker/Podman/Kubernetes sandboxes with `StandbyPool`, browser sessions, and tunnel client. |
| [`crates/ferricheck-core/`](crates/ferricheck-core/README.md) | Shared domain models (all 14 check kinds, SLOs, RFC 9421 Web Bot Auth), runner wire protocol, stream multiplexer, and assertion engine. |
| [`crates/ferricheck-sandbox/`](crates/ferricheck-sandbox/README.md) | Minimal container-side bridge & `exec` wrapper built into `Dockerfile.sandbox` (`ferricheck-job`). |
| [`crates/ferricheck-cli-common/`](crates/ferricheck-cli-common/README.md) | Shared CLI flags (`--output json`, `--log-json`), `{ ok, data, error }` envelope, logging, and optional OTLP tracing. |
| [`crates/ferricheck-load/`](crates/ferricheck-load/README.md) | Multi-replica load & soak test harness (`just load`) for suite scale, sessions, tunnels, failover, and dispatch latency. |
| [`web/`](web/README.md) | TanStack Start (React 19 + SSR + shadcn/ui) web application, Markdoc `/docs` portal, and `ferridriver` end-to-end specs. |
| [`deploy/`](deploy/README.md) | Production deployment templates: [Docker Compose](deploy/compose/README.md), [Kubernetes Helm](deploy/helm/ferricheck/README.md), and [Hetzner Cloud](deploy/hetzner/README.md). |
| [`terraform-provider-ferricheck/`](terraform-provider-ferricheck/README.md) | Official Go Terraform provider (15 resources, 3 data sources) built on `terraform-plugin-framework`. |
| [`docs/`](docs/README.md) | Engineering documentation: [`ARCHITECTURE.md`](docs/ARCHITECTURE.md), [`capabilities.md`](docs/capabilities.md), and historical [`design/`](docs/design/README.md) notes. |

## Container Images

Published multi-arch (`linux/amd64`, `linux/arm64`) images on GitHub Container Registry:

- `ghcr.io/salamaashoush/ferricheck` — control plane (`ferricheck-server`), CLI/runner/tunnel (`ferricheck`), and `ferridriver v0.9.0` with Chromium & axe-core.
- `ghcr.io/salamaashoush/ferricheck-web` — SSR web UI and `/docs` portal.
- `ghcr.io/salamaashoush/ferricheck-job` — hardened per-job sandbox image (`Dockerfile.sandbox`) with `ferricheck-sandbox`, `ferridriver v0.9.0`, Chromium, Firefox, WebKit, Lightpanda, and axe-core.

## License

ferricheck is licensed under the **[Functional Source License, Version 1.1, ALv2 Future License (FSL-1.1-ALv2)](LICENSE)**. You are free to self-host, modify, and use ferricheck internally for any purpose other than offering a competing commercial service, and each release automatically converts to **Apache-2.0** two years after publication.

## Security

Please report vulnerabilities privately following the process in [`SECURITY.md`](SECURITY.md) rather than opening a public GitHub issue.

## Contributing

Contributions are welcome! Read [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) before opening a pull request, and check [`CLAUDE.md`](CLAUDE.md) for codebase conventions and verification commands.
