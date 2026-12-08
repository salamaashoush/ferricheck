# `ferricheck-runner`

The execution library powering `ferricheck runner`, `ferricheck tunnel`, and `ferricheck-server serve --embedded-runner`. Runners make outbound connections only (HTTPS + WebSockets for live sessions and tunnels), so they can run behind corporate firewalls with zero open inbound ports.

## Architecture & Modules

- **Check & Suite Executors (`src/exec/`)** — powered by **[`ferridriver v0.9.0`](https://github.com/salamaashoush/ferridriver/releases/tag/v0.9.0)** for browser workloads and native Rust clients for network/protocol checks:
  - Network & API: `http`, `multistep` (chained extraction & redaction), `tcp`, `dns`, `ssl`.
  - Browser & QA (`ferridriver v0.9.0`): `browser` (Chromium, Firefox, WebKit, plain scripts & test files), `performance` (Web Vitals), `accessibility` (axe-core + page quality), `audit` (unified Lighthouse + security headers), `heap` (V8 memory-leak diffing), `webmcp` (Chromium WebMCP site contract checks), `suite` (distributed JS/TS & Gherkin BDD suites), and `visual` (managed screenshot comparisons & draw-to-mask regions).
  - AI & MCP Protocols: `mcp` (Streamable-HTTP handshake, RFC 9728 OAuth discovery, SHA-256 schema drift, `tools/call`) and `llm` (streaming TTFT, stall detection, tokens/sec, JSON Schema validation).
- **Per-Job Egress Proxy (`src/egress.rs`)** — intercepts browser traffic to enforce private/loopback/link-local SSRF denials (unless `FERRICHECK_ALLOW_PRIVATE_TARGETS=true`) or route requests cleanly through a job's private tunnel.
- **Sandboxes & `StandbyPool` (`src/sandbox/`)** — isolates untrusted browser checks, suites, and sessions in single-use containers/pods (`FERRICHECK_SANDBOX=docker|podman|kubernetes`) built from [`Dockerfile.sandbox`](../../Dockerfile.sandbox) with `--network none`, read-only root, dropped capabilities, memory/CPU/PID/disk limits, and [`ferricheck-sandbox`](../ferricheck-sandbox/README.md) as the loopback bridge. **`StandbyPool`** (`src/sandbox/standby.rs`) maintains pre-booted empty containers so jobs skip cold container startup while staying strictly single-use.
- **Browser Sessions (`src/session/`)** — runs Chromium sessions for CDP, MCP, interactive recording, and the built-in agent, streaming live frames, console/network diagnostics, and signed-in storage state back through the control plane or session gateway.
- **Tunnel Agent (`src/tunnel.rs`)** — outbound multiplexed WebSocket tunnel forwarding TCP streams to allowed internal hosts/CIDRs with `/healthz` and `/readyz` probes.
- **Secret Redaction (`src/secrets.rs`)** — scrubs resolved secrets and storage-state cookies from logs, errors, traces, and captured traffic before anything is uploaded.

## Running & Testing

```bash
# Run a standalone runner joining a location
FERRICHECK_URL=http://localhost:8080 \
FERRICHECK_LOCATION_KEY=fcl_... \
cargo run -p ferricheck -- runner

# Run runner unit tests
cargo test -p ferricheck-runner
```

See [`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md#executing-work) and [`docs/capabilities.md`](../../docs/capabilities.md) for runner capabilities and sandbox guarantees.
