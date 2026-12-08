# `ferricheck-server`

The operator control plane binary and library: axum REST API (`/api/v1`), 129-tool Streamable-HTTP MCP server (`/mcp`), Postgres 18 scheduler/engine/notifier loops, browser session relay & gateway, multi-provider BYOK AI + built-in agent, SIEM audit streaming, and Staff Instance Admin diagnostics.

## Subcommands

| Command | Description |
|---|---|
| `ferricheck-server serve` | Run the control plane (API, scheduler, engine, notifier, maintenance, agent loop, SIEM stream, Prometheus `/metrics`). Pass `--embedded-runner` (`FERRICHECK_EMBEDDED_RUNNER=true`) when built with `embedded-runner` for a single-binary self-hosted install. |
| `ferricheck-server gateway` | Dedicated browser session gateway (live views, CDP/MCP relays, runner session sockets) isolated from API replicas (`FERRICHECK_SESSION_URL`). |
| `ferricheck-server migrate` | Apply the 6 squashed domain baseline Postgres 18 SQLx migrations (`migrations/0001_identity_and_tenancy.sql` … `0006_observability_audit_and_billing.sql`) and encrypted data migrations, then exit. |
| `ferricheck-server keys status` | Inspect operator encryption key and per-organization data key rotation status. |
| `ferricheck-server operator grant \| list \| ...` | Manage staff privileges and operator-organization roles directly against the database. |
| `ferricheck-server openapi` | Emit the OpenAPI 3.1 JSON document (`just generate` writes `web/src/api/openapi.json` and updates TypeScript types). |
| `ferricheck-server healthcheck` | Probe a running control plane's HTTP health endpoint (`/healthz` or `/readyz`) for container healthchecks without `curl`. |

## Editions & Cargo Features

- **`FERRICHECK_EDITION=self-hosted|cloud`** (default: `self-hosted`) — single explicit runtime toggle separating self-hosted installs (zero feature paywalls under `FSL-1.1-ALv2`, billing routes and loops disabled, refuses to boot if `STRIPE_*` is set) from commercial SaaS (`src/cloud/` plans, quotas, `organization_billing`, and optional Stripe billing).
- **BYOK AI & Bedrock** — per-org AI provider settings live at `/api/v1/orgs/{org}/ai-provider` (gated by `ai.manage`), and Amazon Bedrock uses dedicated `FERRICHECK_BEDROCK_REGION` / `FERRICHECK_BEDROCK_ACCESS_KEY_ID` / `FERRICHECK_BEDROCK_SECRET_ACCESS_KEY` / `AWS_BEARER_TOKEN_BEDROCK` credentials decoupled from S3 `AWS_*` storage variables.

| Feature | Default | Description |
|---|---|---|
| `embedded-runner` | Yes | Links `ferricheck-runner` so `ferricheck-server serve --embedded-runner` works in single-box installs (`ghcr.io/salamaashoush/ferricheck-selfhost`). Omit with `--no-default-features` for the slim control-plane-only binary (`ghcr.io/salamaashoush/ferricheck-server`, ~45 MB). |
| `otel` | No | Export control-plane traces over OTLP (`OTEL_EXPORTER_OTLP_*`), forwarded through [`ferricheck-cli-common`](../ferricheck-cli-common/README.md). |

## Requirements & Development

- **Postgres 18** (`DATABASE_URL`, started locally via `just up`).
- **`FERRICHECK_SECRET_KEY`** (32 random bytes, base64: `openssl rand -base64 32`) for envelope encryption of secrets, browser files, Web Bot Auth seeds, and SIEM/AI credentials.
- Compile-time SQL checking uses `.sqlx/` offline metadata (`SQLX_OFFLINE=true` in CI); run `just prepare` after changing any `sqlx::query!` call.

```bash
# Run locally with an embedded runner on :8080
just serve

# Build the slim control-plane-only binary with OTLP tracing (no embedded runner)
cargo build --release -p ferricheck-server --no-default-features --features otel

# Run server unit and integration tests (requires DATABASE_URL in .env)
cargo test -p ferricheck-server
```

See [`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md) for hot-path query design, multi-replica locking (`FOR UPDATE SKIP LOCKED`), and security invariants.
