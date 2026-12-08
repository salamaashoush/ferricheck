# `ferricheck-server`

The operator control plane binary and library: axum REST API (`/api/v1`), 129-tool Streamable-HTTP MCP server (`/mcp`), Postgres 18 scheduler/engine/notifier loops, browser session relay & gateway, multi-provider BYOK AI + built-in agent, SIEM audit streaming, and Staff Instance Admin diagnostics.

## Subcommands

| Command | Description |
|---|---|
| `ferricheck-server serve` | Run the control plane (API, scheduler, engine, notifier, maintenance, agent loop, SIEM stream, Prometheus `/metrics`). Pass `--embedded-runner` (`FERRICHECK_EMBEDDED_RUNNER=true`) for a single-binary self-hosted install. |
| `ferricheck-server gateway` | Dedicated browser session gateway (live views, CDP/MCP relays, runner session sockets) isolated from API replicas (`FERRICHECK_SESSION_URL`). |
| `ferricheck-server migrate` | Apply SQLx schema migrations and encrypted data migrations, then exit. |
| `ferricheck-server keys status` | Inspect operator encryption key and per-organization data key rotation status. |
| `ferricheck-server operator grant \| list \| ...` | Manage staff privileges and operator-organization roles directly against the database. |
| `ferricheck-server openapi` | Emit the OpenAPI 3.1 JSON document (`just generate` writes `web/src/api/openapi.json` and updates TypeScript types). |

## Cargo Features

| Feature | Default | Description |
|---|---|---|
| `cloud` | Yes | Commercial SaaS billing, Stripe checkout/webhooks, and plan enforcement. Self-hosted installs auto-detect unlicensed/unconfigured Stripe at runtime with zero feature paywalls; build with `--no-default-features` for a stripped self-hosted-only binary. |
| `otel` | No | Export control-plane traces over OTLP (`OTEL_EXPORTER_OTLP_*`), forwarded through [`ferricheck-cli-common`](../ferricheck-cli-common/README.md). |

## Requirements & Development

- **Postgres 18** (`DATABASE_URL`, started locally via `just up`).
- **`FERRICHECK_SECRET_KEY`** (32 random bytes, base64: `openssl rand -base64 32`) for envelope encryption of secrets, browser files, Web Bot Auth seeds, and SIEM/AI credentials.
- Compile-time SQL checking uses `.sqlx/` offline metadata (`SQLX_OFFLINE=true` in CI); run `just prepare` after changing any `sqlx::query!` call.

```bash
# Run locally with an embedded runner on :8080
just serve

# Build a stripped self-hosted binary with OTLP tracing
cargo build --release -p ferricheck-server --no-default-features --features otel

# Run server unit and integration tests (requires DATABASE_URL in .env)
cargo test -p ferricheck-server
```

See [`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md) for hot-path query design, multi-replica locking (`FOR UPDATE SKIP LOCKED`), and security invariants.
